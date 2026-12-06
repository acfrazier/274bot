//! Headless frozen-catalog proof through production Play.
//!
//! The ignored live cell starts one real catalog card only after its registered
//! scenario has completed all preparation waits. The production slot thread
//! remains the sole owner of gameplay actions; this harness observes snapshots.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::obj_names::ObjNames;
use api::snapshot::{GameSnapshot, LocView, SceneView, WorldTile};
use host::Pump;
use host_play::catalog_core::*;
use host_play::{ProfileOptions, ScriptStartHandle, SharedClientTemplate};
use scenario::{RunnerStatus, ScenarioRunner};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use vault::{Profile, ProfileSettings};

const SUPPORT_MATRIX: &str = include_str!("fixtures/catalog-support-matrix.json");
const GNOME_WEST_MAGICS: (i32, i32, i32) = GNOME_SOUTH_BANK_MAGIC_STAND;
fn steel_pickaxe_id() -> i32 {
    r289_item_id("rune_pickaxe")
}
/// The current frozen 96410ec5 reference catalog. CookBot's source hash is
/// shared with the support-matrix row, while this registry hash identifies 964.
const REFERENCE_COMMIT_964: &str = "96410ec5c779f3d8fe537268cae1a21c0174d16c";
const REFERENCE_REGISTRY_SHA_964: &str =
    "7342e41e4708be662c2477052ba182e2f4839b1ed23ec09f739300bc745ebe21";

fn r289_item_id(alias: &str) -> i32 {
    api::game_data::for_revision(client::io::ClientRevision::R289)
        .expect("selected R289 game data")
        .item_by_alias(alias)
        .unwrap_or_else(|| panic!("selected R289 game data lacks item alias {alias:?}"))
        .id
}
#[derive(Debug, Deserialize)]
struct SupportMatrix {
    catalogs: Vec<CatalogLedger>,
    rows: Vec<CardLedger>,
}

#[derive(Debug, Clone, Deserialize)]
struct CatalogLedger {
    commit: String,
    identity: String,
    read_only_path: String,
    registry_path: String,
    registry_sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
struct CardLedger {
    display_name: String,
    catalog_commit: String,
    source_path: String,
    source_sha256: String,
    revision: u16,
    /// The card's own frozen settings schema, as recorded in the matrix. Kept as
    /// raw JSON so a list/tile default cannot break the parse.
    #[serde(default)]
    settings_and_behavior_branches: Vec<DeclaredSetting>,
}

#[derive(Debug, Clone, Deserialize)]
struct DeclaredSetting {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    options: Vec<Value>,
    #[serde(default)]
    min: Option<Value>,
    #[serde(default)]
    max: Option<Value>,
}

fn support_matrix() -> Result<SupportMatrix, String> {
    serde_json::from_str(SUPPORT_MATRIX).map_err(|error| format!("support matrix: {error}"))
}

fn validate_commit(commit: &str) -> Result<(), String> {
    if commit.len() != 40
        || !commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(format!(
            "CATALOG_COMMIT must be the exact lowercase 40-hex frozen commit, got {commit:?}"
        ));
    }
    Ok(())
}

fn catalog_ledger<'a>(
    matrix: &'a SupportMatrix,
    commit: &str,
) -> Result<&'a CatalogLedger, String> {
    validate_commit(commit)?;
    let rows = matrix
        .catalogs
        .iter()
        .filter(|catalog| catalog.commit == commit)
        .collect::<Vec<_>>();
    match rows.as_slice() {
        [catalog] => Ok(*catalog),
        [] => Err(format!(
            "CATALOG_COMMIT {commit} is not frozen in support-matrix.json"
        )),
        _ => Err(format!(
            "CATALOG_COMMIT {commit} is duplicated in support-matrix.json"
        )),
    }
}

fn ledger_card(
    matrix: &SupportMatrix,
    commit: &str,
    revision: u16,
    case: CoreCase,
) -> Result<CardLedger, String> {
    let rows = matrix
        .rows
        .iter()
        .filter(|row| {
            row.catalog_commit == commit
                && row.revision == revision
                && row.display_name == case.card_name()
        })
        .cloned()
        .collect::<Vec<_>>();
    match rows.as_slice() {
        [row] => Ok(row.clone()),
        [] => Err(format!(
            "support matrix has no {} row for catalog {commit} revision {revision}",
            case.card_name()
        )),
        _ => Err(format!(
            "support matrix has duplicate {} rows for catalog {commit} revision {revision}",
            case.card_name()
        )),
    }
}

fn safe_catalog_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let relative = Path::new(relative);
    if relative.is_absolute()
        || relative.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("unsafe support-matrix catalog path {relative:?}"));
    }
    Ok(root.join(relative))
}

fn frozen_catalog_root(commit: &str) -> Option<PathBuf> {
    let catalogs_root = match std::env::var_os("RS2B0T_CATALOGS_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        Some(root) => root,
        None if std::env::var_os("GITHUB_ACTIONS").as_deref()
            == Some(std::ffi::OsStr::new("true")) =>
        {
            eprintln!(
                "Skipping frozen catalog tests: set RS2B0T_CATALOGS_ROOT (GITHUB_ACTIONS=true)"
            );
            return None;
        }
        None => panic!(
            "RS2B0T_CATALOGS_ROOT must name a directory containing the frozen rs2b0t checkouts"
        ),
    };
    let root = catalogs_root.join(format!("rs2b0t-{commit}"));
    if root.is_dir() {
        return Some(root);
    }
    if std::env::var_os("GITHUB_ACTIONS").as_deref() == Some(std::ffi::OsStr::new("true")) {
        eprintln!(
            "Skipping frozen catalog tests: required checkout is missing at {} (GITHUB_ACTIONS=true)",
            root.display()
        );
        None
    } else {
        panic!(
            "required frozen rs2b0t checkout is missing at {}; set RS2B0T_CATALOGS_ROOT",
            root.display()
        )
    }
}

fn frozen_catalog_roots() -> Option<[PathBuf; 2]> {
    Some([
        frozen_catalog_root(CATALOG_COMMIT_A)?,
        frozen_catalog_root(CATALOG_COMMIT_B)?,
    ])
}

fn hash_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    Ok(script_js::JsCache::origin_sha(&bytes))
}

fn verify_source_identity(root: &Path, row: &CardLedger) -> Result<PathBuf, String> {
    let path = safe_catalog_path(root, &row.source_path)?;
    let actual = hash_file(&path)?;
    if actual != row.source_sha256 {
        return Err(format!(
            "source SHA-256 mismatch for {}: expected {}, got {}",
            path.display(),
            row.source_sha256,
            actual
        ));
    }
    Ok(path)
}

fn verify_registry_identity(root: &Path, catalog: &CatalogLedger) -> Result<PathBuf, String> {
    let path = safe_catalog_path(root, &catalog.registry_path)?;
    let actual = hash_file(&path)?;
    if actual != catalog.registry_sha256 {
        return Err(format!(
            "registry SHA-256 mismatch for {}: expected {}, got {}",
            path.display(),
            catalog.registry_sha256,
            actual
        ));
    }
    Ok(path)
}
fn verify_reference_registry_identity(root: &Path) -> Result<PathBuf, String> {
    let path = safe_catalog_path(root, "src/bot/scripts/index.ts")?;
    let actual = hash_file(&path)?;
    if actual != REFERENCE_REGISTRY_SHA_964 {
        return Err(format!(
            "964 reference registry SHA-256 mismatch for {}: expected {}, got {actual}",
            path.display(),
            REFERENCE_REGISTRY_SHA_964
        ));
    }
    Ok(path)
}

fn witness<'a>(
    case: CoreCase,
    baseline: &Observation,
    observations: impl IntoIterator<Item = &'a Observation>,
) -> CoreWitness {
    let mut witness = CoreWitness::new(case, baseline.clone());
    for observation in observations {
        witness.observe(observation);
    }
    witness
}

#[derive(Clone)]
struct PendingStart {
    js: String,
    checked: script_js::CheckedLoad,
    settings: Option<Map<String, Value>>,
    siblings: Vec<(String, String)>,
}

struct LiveState {
    runner: ScenarioRunner,
    case: CoreCase,
    account: String,
    names: Arc<ObjNames>,
    snapshot: GameSnapshot,
    pump: Pump,
    start_handle: Option<ScriptStartHandle>,
    pending: Option<PendingStart>,
    baseline: Option<Observation>,
    start_preparation: HerbCleanerStartPreparation,
    witness: Option<CoreWitness>,
    start_error: Option<String>,
    start_count: u32,
    fire_mode: bool,
    fire_seen_tick: Option<u32>,
}

impl LiveState {
    fn publish(&mut self, client: &client::client::Client) -> Observation {
        let drain = self.pump.drain_client(client);
        host::publish_snapshot(&mut self.snapshot, client, drain);
        let observation = Observation::from_snapshot(&self.snapshot, &self.names);
        if self.case == CoreCase::HerbCleanerEmptyBank {
            self.start_preparation.observe(&self.account, &observation);
        }
        observation
    }

    fn capture_baseline(&mut self, observation: &Observation) -> Result<(), String> {
        if !observation.ingame || observation.scene_state != 2 {
            return Err(format!(
                "Start baseline is not attached ingame scene2: {observation:?}"
            ));
        }
        let player = observation
            .player
            .as_deref()
            .ok_or_else(|| "Start baseline has no local player".to_string())?;
        let expected_player = client::util::jstring::JString::to_screen_name(&self.account);
        if !player.eq_ignore_ascii_case(&expected_player) {
            return Err(format!(
                "Start baseline player {player:?} is not fresh account {:?}",
                self.account
            ));
        }
        let start_preparation = if self.case == CoreCase::HerbCleanerEmptyBank {
            self.start_preparation
                .receipt_for(&self.account, observation)
        } else {
            None
        };
        validate_case_baseline_with_preparation(
            self.case,
            observation,
            start_preparation.as_ref(),
        )?;
        if self.fire_mode {
            let logs = observation.item_id(r289_item_id("logs"));
            let tinderbox = observation.item_id(r289_item_id("tinderbox"));
            if logs != 1 || tinderbox != 1 {
                return Err(format!(
                    "Fire Start baseline tick {} needs exactly one seeded Logs and Tinderbox, got logs={logs} tinderbox={tinderbox}",
                    observation.tick
                ));
            }
            if fire_near_player(observation) {
                return Err(format!(
                    "Fire Start baseline tick {} already has a Fire within 2 tiles; cannot attribute the lit Fire to this CookBot",
                    observation.tick
                ));
            }
        }
        self.baseline = Some(observation.clone());
        self.witness = Some(CoreWitness::new_with_start_preparation(
            self.case,
            observation.clone(),
            start_preparation,
        ));
        println!(
            "{}",
            json!({
                "phase": "baseline-after-preparation",
                "scenario": self.case,
                "account": self.account,
                "fire_inventory_seed": self.fire_mode.then(|| json!({
                    "logs": observation.item_id(r289_item_id("logs")),
                    "tinderbox": observation.item_id(r289_item_id("tinderbox")),
                })),
                "observation": observation,
            })
        );
        Ok(())
    }

    fn frame(&mut self, client: &mut client::client::Client, hold: bool) {
        let observation = self.publish(client);
        let at_start = self.runner.on_start_script();
        if self.fire_mode
            && self.start_count == 1
            && self.fire_seen_tick.is_none()
            && fire_near_player(&observation)
        {
            self.fire_seen_tick = Some(observation.tick);
        }
        if at_start && self.baseline.is_none() {
            if let Err(error) = self.capture_baseline(&observation) {
                self.start_error = Some(error);
                return;
            }
        } else if self.start_count == 1 {
            if let Some(witness) = self.witness.as_mut() {
                witness.observe(&observation);
            }
        }

        if at_start && self.pending.is_some() {
            let Some(handle) = self.start_handle.as_ref() else {
                self.start_error =
                    Some("StartScript reached before ScriptStartHandle install".into());
                return;
            };
            let pending = self.pending.as_ref().expect("pending checked");
            match handle.start_load(
                &self.account,
                pending.js.clone(),
                pending.checked,
                pending.settings.clone(),
                pending.siblings.clone(),
            ) {
                Ok(()) => {
                    self.pending = None;
                    self.start_count += 1;
                    println!(
                        "{}",
                        json!({"phase": "start", "account": self.account, "count": self.start_count})
                    );
                }
                Err(error) => {
                    self.start_error = Some(format!("catalog Start refused: {error}"));
                    return;
                }
            }
        }

        if !matches!(
            self.runner.status(),
            RunnerStatus::Passed | RunnerStatus::Failed(_)
        ) {
            self.runner.tick_with_hold(client, hold);
        }
    }
}

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Result<Self, String> {
        let serial = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("clock: {error}"))?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "274bot-catalog-boundary-{}-{serial}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)
            .map_err(|error| format!("create {}: {error}", path.display()))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn required(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("{name} is required"))
}

fn selected_profile(
    revision: u16,
    nav_pack: PathBuf,
    catalog_root: PathBuf,
    _temp: &Path,
) -> Result<(Arc<host_play::ServerProfile>, Arc<SharedClientTemplate>), String> {
    let options = ProfileOptions {
        profile: Some(format!("local-{revision}")),
        revision: Some(revision.to_string()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(host_play::live_ports::env_port(
            "WORLD_GAME_PORT",
            if revision == 289 { 44594 } else { 43594 },
        )),
        http_port: Some(host_play::live_ports::env_port(
            "WORLD_HTTP_PORT",
            if revision == 289 { 1080 } else { 80 },
        )),
        nav_pack: Some(nav_pack),
        nav_flags: std::env::var_os("CATALOG_NAV_FLAGS").map(PathBuf::from),
        engine_dir: std::env::var_os("CATALOG_ENGINE_DIR").map(PathBuf::from),
        #[cfg(feature = "test-support")]
        vault_path: Some(_temp.join("vault")),
        catalog_root: Some(catalog_root),
        ..ProfileOptions::default()
    };
    let profile = options.resolve_preset(None)?.bind()?;
    if profile.profile_class() != host_play::ProfileClass::Local
        || profile.client().game_host() != "127.0.0.1"
    {
        return Err("catalog proof requires a loopback-only local profile".into());
    }
    let template = SharedClientTemplate::load(Arc::clone(&profile))?;
    if template.world().is_none() {
        return Err("selected template has no navigation world".into());
    }
    Ok((profile, template))
}

fn explicit_settings(schema: &[script::SettingDef]) -> Result<Map<String, Value>, String> {
    let Some(raw) = std::env::var_os("CATALOG_SETTINGS_JSON") else {
        return Ok(Map::new());
    };
    let raw = raw
        .into_string()
        .map_err(|_| "CATALOG_SETTINGS_JSON is not UTF-8".to_string())?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|error| format!("malformed CATALOG_SETTINGS_JSON: {error}"))?;
    let map = value
        .as_object()
        .cloned()
        .ok_or_else(|| "CATALOG_SETTINGS_JSON must be a JSON object".to_string())?;
    for key in map.keys() {
        if !schema.iter().any(|field| field.id == *key) {
            return Err(format!("CATALOG_SETTINGS_JSON has unknown setting {key:?}"));
        }
    }
    Ok(map)
}

fn printable_settings(settings: &Map<String, Value>) -> Map<String, Value> {
    settings
        .iter()
        .map(|(key, value)| {
            let lower = key.to_ascii_lowercase();
            let value = if ["password", "passphrase", "token", "secret", "private_key"]
                .iter()
                .any(|needle| lower.contains(needle))
            {
                Value::String("[REDACTED]".into())
            } else {
                value.clone()
            };
            (key.clone(), value)
        })
        .collect()
}

fn prepare_catalog_card(
    root: &Path,
    temp: &Path,
    row: &CardLedger,
    case: CoreCase,
    scenario_inject: Option<&'static [scenario::ScriptSettingInject]>,
) -> Result<(PendingStart, Value), String> {
    let source_path = verify_source_identity(root, row)?;
    let references = host_play::local_state::LocalStateService::open_process(
        host_play::local_state::StateRoot::new(temp.join("state-root")),
    )
    .catalogue_references();
    let mut library = script_js::JsLibrary::with_cache(references, temp.join("js-cache"));
    let registered = library.register_rs2b0t_effective(root)?;
    if registered == 0 {
        return Err("frozen catalog registered no script cards".into());
    }
    library.ensure_js(script::ScriptSource::Catalog, case.card_name())?;
    let card = library
        .get(script::ScriptSource::Catalog, case.card_name())
        .cloned()
        .ok_or_else(|| format!("catalog registry has no {} card", case.card_name()))?;
    let canonical_source = source_path
        .canonicalize()
        .map_err(|error| format!("canonicalize {}: {error}", source_path.display()))?;
    let canonical_card = card
        .path
        .canonicalize()
        .map_err(|error| format!("canonicalize {}: {error}", card.path.display()))?;
    if canonical_card != canonical_source {
        return Err(format!(
            "registry path mismatch for {}: ledger {}, loader {}",
            case.card_name(),
            source_path.display(),
            card.path.display()
        ));
    }
    if card.sha256 != row.source_sha256 {
        return Err(format!(
            "loader source hash mismatch for {}: ledger {}, loader {}",
            case.card_name(),
            row.source_sha256,
            card.sha256
        ));
    }
    if let Some(import) = &card.unloadable {
        return Err(format!("{} is unloadable: {import}", case.card_name()));
    }

    let scenario_settings = scenario::settings_inject_map(scenario_inject).unwrap_or_default();
    let explicit = explicit_settings(&card.settings_schema)?;
    // Required order for this controlled proof: schema defaults, scenario
    // injections, then explicit one-cell settings. Nothing is persisted.
    let settings = script::merge_bag(&card.settings_schema, &scenario_settings, Some(&explicit));
    let siblings = script_js::resolve_sibling_modules(
        &card.path,
        &card.origin,
        library.cache(),
        script_js::CacheMeta {
            kind: card.kind,
            source: card.source,
            shape: None,
        },
    )?;
    let sibling_hashes = siblings
        .iter()
        .map(|(url, js)| {
            json!({
                "module": url,
                "compiled_sha256": script_js::JsCache::origin_sha(js.as_bytes()),
            })
        })
        .collect::<Vec<_>>();
    let identity = json!({
        "card": case.card_name(),
        "source_path": card.path,
        "source_sha256": card.sha256,
        "compiled_sha256": script_js::JsCache::origin_sha(card.js.as_bytes()),
        "siblings": sibling_hashes,
        "settings": printable_settings(&settings),
    });
    Ok((
        PendingStart {
            js: card.js,
            checked: card.checked,
            settings: (!settings.is_empty()).then_some(settings),
            siblings,
        },
        identity,
    ))
}
fn fire_near_player(observation: &Observation) -> bool {
    let Some((x, z, level)) = observation.tile else {
        return false;
    };
    observation.loc_facts.iter().any(|loc| {
        loc.name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case("Fire"))
            && loc.level == level
            && (loc.x - x).abs().max((loc.z - z).abs()) <= 2
    })
}

fn inventory_seed_step(
    name: &'static str,
    command: &'static str,
    item_id: i32,
    budget_ticks: u32,
) -> scenario::Step {
    scenario::Step {
        name,
        kind: scenario::StepKind::Perform {
            send: Box::new(move |client, _| api::interact::cheat(client, command).is_sent()),
        },
        wait: scenario::Wait {
            arm: scenario::Proof::ItemId {
                id: item_id,
                count: 1,
            },
            budget_ticks,
        },
    }
}

fn fire_proof_step(name: &'static str, arm: scenario::Proof, budget_ticks: u32) -> scenario::Step {
    scenario::Step {
        name,
        kind: scenario::StepKind::Perform {
            send: Box::new(|_, _| true),
        },
        wait: scenario::Wait { arm, budget_ticks },
    }
}

fn prepare_cook_bot_fire_scenario(
    scenario: &mut scenario::Scenario,
    logs_id: i32,
    tinderbox_id: i32,
    salmon_id: i32,
) -> Result<(), String> {
    let budget_ticks = scenario
        .steps
        .iter()
        .find(|step| step.name == "watch Cooking XP from the Catherby Range after Start")
        .map(|step| step.wait.budget_ticks)
        .ok_or_else(|| "CookBot scenario has no established Cooking XP watch budget".to_string())?;
    let start_index = scenario
        .steps
        .iter()
        .position(|step| matches!(&step.kind, scenario::StepKind::StartScript))
        .ok_or_else(|| "CookBot scenario has no catalog Start step".to_string())?;
    let start_step = scenario.steps.remove(start_index);
    scenario.steps.truncate(start_index);
    scenario.steps.push(inventory_seed_step(
        "seed one Logs in the account inventory",
        "give logs 1",
        logs_id,
        budget_ticks,
    ));
    scenario.steps.push(inventory_seed_step(
        "seed one Tinderbox in the account inventory",
        "give tinderbox 1",
        tinderbox_id,
        budget_ticks,
    ));
    scenario.steps.push(start_step);
    scenario.steps.extend([
        fire_proof_step(
            "watch Firemaking XP from CookBot lighting its seeded Logs",
            scenario::Proof::StatXpGain { id: 11, min: 1 },
            budget_ticks,
        ),
        fire_proof_step(
            "watch CookBot consume its seeded Logs",
            scenario::Proof::ItemIdAtMost {
                id: logs_id,
                count: 0,
            },
            budget_ticks,
        ),
        fire_proof_step(
            "watch Cooking XP from CookBot Fire",
            scenario::Proof::StatXpGain { id: 7, min: 1 },
            budget_ticks,
        ),
        fire_proof_step(
            "watch CookBot produce cooked salmon",
            scenario::Proof::ItemId {
                id: salmon_id,
                count: 1,
            },
            budget_ticks,
        ),
    ]);
    scenario.name = "cook_bot_fire";
    scenario.proof = scenario::Proof::ItemId {
        id: salmon_id,
        count: 1,
    };
    Ok(())
}

fn settings_string<'a>(identity: &'a Value, key: &str) -> Option<&'a str> {
    identity
        .pointer("/settings")
        .and_then(Value::as_object)
        .and_then(|settings| settings.get(key))
        .and_then(Value::as_str)
}

/// Accumulated CoreWitness plus latest observation for catalog FAIL/timeout
/// receipts. Does not change success, deadline, or lifecycle policy.
fn accumulated_core(witness: Option<&CoreWitness>) -> Value {
    witness
        .map(|witness| {
            witness
                .qualify()
                .unwrap_or_else(|error| json!({"error": error, "witness": witness}))
        })
        .unwrap_or_else(|| json!({"error": "no Start baseline"}))
}

fn run_cell() -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") {
        return Ok(());
    }
    let revision = required("CATALOG_REVISION")?
        .parse::<u16>()
        .map_err(|_| "CATALOG_REVISION must be 274 or 289".to_string())?;
    if !matches!(revision, 274 | 289) {
        return Err("CATALOG_REVISION must be 274 or 289".into());
    }
    let Some(root) = api::test_support::local_asset_path(
        "CATALOG_ROOT",
        "",
        "real frozen script catalog for the catalog boundary live proof",
    ) else {
        return Ok(());
    };
    if !root.is_dir() {
        return Err(format!(
            "CATALOG_ROOT is not a directory: {}",
            root.display()
        ));
    }
    let commit = required("CATALOG_COMMIT")?;
    let case = CoreCase::parse(&required("CATALOG_SCENARIO")?)?;
    validate_case_catalog(case, &commit)?;
    let reference_catalog = commit == REFERENCE_COMMIT_964;
    if reference_catalog && (revision != 289 || case != CoreCase::CookBot) {
        return Err("the 964 reference live path is limited to R289 CookBot".into());
    }
    let Some(nav_pack) = api::test_support::local_asset_path(
        "CATALOG_NAV_PACK",
        "",
        "real navigation pack for the catalog boundary live proof",
    ) else {
        return Ok(());
    };
    let matrix = support_matrix()?;
    let ledger_commit = if reference_catalog {
        CATALOG_COMMIT_B
    } else {
        commit.as_str()
    };
    let catalog = catalog_ledger(&matrix, ledger_commit)?;
    let row = ledger_card(&matrix, ledger_commit, revision, case)?;
    let registry_path = if reference_catalog {
        verify_reference_registry_identity(&root)?
    } else {
        verify_registry_identity(&root, catalog)?
    };
    let registry_sha256 = hash_file(&registry_path)?;

    let mut scenario = scenario::get(case.scenario_name())
        .ok_or_else(|| format!("scenario registry has no {}", case.scenario_name()))?;
    if scenario.settings.start_script != Some(case.card_name()) {
        return Err(format!(
            "scenario {} resolves card {:?}, expected {}",
            case.scenario_name(),
            scenario.settings.start_script,
            case.card_name()
        ));
    }
    let scenario_inject = scenario.settings.script_settings_inject;
    let deadline = scenario.settings.deadline;
    let mainland = scenario.seed.mainland;
    scenario.settings.nav.engine_speed_ms = None;

    let temp = TempRoot::new()?;
    let (profile, template) = selected_profile(revision, nav_pack, root.clone(), temp.path())?;
    let (pending, card_identity) =
        prepare_catalog_card(&root, temp.path(), &row, case, scenario_inject)?;
    let fire_mode = settings_string(&card_identity, "surface") == Some("Fire");
    if fire_mode {
        if case != CoreCase::CookBot
            || settings_string(&card_identity, "fish") != Some("Raw salmon")
            || settings_string(&card_identity, "location") != Some("Catherby")
            || settings_string(&card_identity, "logType") != Some("Logs")
        {
            return Err(
                "the CookBot Fire proof requires Raw salmon, Catherby, and Logs settings".into(),
            );
        }
        prepare_cook_bot_fire_scenario(
            &mut scenario,
            r289_item_id("logs"),
            r289_item_id("tinderbox"),
            r289_item_id("salmon"),
        )?;
    }
    let names = host_play::mint_live_names(1);
    let account = names
        .first()
        .cloned()
        .ok_or_else(|| "failed to mint live account".to_string())?;
    let credentials = host_play::mint_live_entries(&names);
    let password = credentials
        .first()
        .map(|(_, password)| password.clone())
        .ok_or_else(|| "failed to mint local credential".to_string())?;

    let mut runner = ScenarioRunner::with_world(scenario, template.world());
    runner.set_map_members(profile.map_members());
    runner.set_live_names(&names);
    runner.set_shot_sink(Box::new(|_, _| {}));

    let state = Arc::new(Mutex::new(LiveState {
        runner,
        case,
        account: account.clone(),
        names: Arc::new(ObjNames::default()),
        snapshot: GameSnapshot::new(),
        pump: Pump::new(),
        start_handle: None,
        pending: Some(pending),
        baseline: None,
        start_preparation: HerbCleanerStartPreparation::default(),
        witness: None,
        start_error: None,
        start_count: 0,
        fire_mode,
        fire_seen_tick: None,
    }));
    let frame_state = Arc::clone(&state);
    let mut play = host_play::run_with_template(
        Arc::clone(&template),
        mainland,
        vec![],
        |_| (None, None),
        move |client, username, frame| {
            let hold = frame.hold;
            let mut state = frame_state.lock().expect("frame_state mutex poisoned");
            if username == state.account {
                state.frame(client, hold);
            }
        },
    )?;
    let obj_names = play.obj_names();
    {
        let mut state = state.lock().expect("state mutex poisoned");
        state.names = Arc::clone(&obj_names);
        state.runner.set_obj_names(obj_names);
        state.start_handle = Some(play.script_start_handle());
    }

    println!(
        "{}",
        json!({
            "phase": "identity",
            "revision": profile.revision().as_i32(),
            "profile": profile.label(),
            "nav_pack": profile.nav_pack(),
            "catalog_commit": commit,
            "catalog_identity": if reference_catalog {
                "current frozen 96410ec5 reference (CookBot-only)"
            } else {
                catalog.identity.as_str()
            },
            "catalog_read_only_path": if reference_catalog {
                root.display().to_string()
            } else {
                catalog.read_only_path.clone()
            },
            "catalog_support_matrix_commit": catalog.commit,
            "catalog_root": root,
            "registry_path": registry_path,
            "registry_sha256": registry_sha256,
            "card": card_identity,
            "account": account,
            "engine_speed_ms": null,
        })
    );

    let account_profile = Profile {
        username: account.clone(),
        password: password.into(),
        uid: (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("clock: {error}"))?
            .as_millis()
            % i32::MAX as u128) as i32,
        settings: ProfileSettings::default(),
    };
    play.try_spawn_slot(account_profile, None, None, None)?;
    play.focus(&account);

    let outer_deadline = Instant::now() + deadline + Duration::from_secs(5);
    let outcome = loop {
        let script_lifecycle = play.script_lifecycle_receipt(&account);
        let script_error = play.script_last_error(&account);
        let mut state = state.lock().expect("state mutex poisoned");
        if state.runner.take_relog_login() {
            if let Some(arm) = play.arm(&account) {
                arm.arm_explicit_login();
            }
        }
        if case == CoreCase::HerbCleanerEmptyBank {
            if let (Some(witness), Some(receipt)) =
                (state.witness.as_mut(), script_lifecycle.clone())
            {
                witness.observe_script_lifecycle(receipt);
            }
        }
        if let Some(error) = script_error {
            let expected_stop =
                case == CoreCase::HerbCleanerEmptyBank && script_lifecycle.is_some();
            if !expected_stop {
                let diagnostic = failure_diagnostic(case, &state.snapshot, &state.names);
                break Err(format!("script error: {error}; diagnostic={diagnostic}"));
            }
        }
        if let Some(error) = state.start_error.take() {
            let diagnostic = failure_diagnostic(case, &state.snapshot, &state.names);
            break Err(format!("{error}; diagnostic={diagnostic}"));
        }
        match state.runner.status() {
            RunnerStatus::Failed(error) => {
                let core = accumulated_core(state.witness.as_ref());
                let diagnostic = failure_diagnostic(case, &state.snapshot, &state.names);
                break Err(format!(
                    "scenario failed: {error}; evidence={:?}; core={core}; diagnostic={diagnostic}",
                    state.runner.evidence()
                ));
            }
            RunnerStatus::Passed => {
                if state.start_count != 1 {
                    break Err(format!(
                        "scenario passed with {} catalog Starts; expected exactly one",
                        state.start_count
                    ));
                }
                let Some(witness) = state.witness.as_ref() else {
                    break Err("scenario passed without a Start baseline".into());
                };
                if state.fire_mode {
                    let Some(fire_seen_tick) = state.fire_seen_tick else {
                        let diagnostic = failure_diagnostic(case, &state.snapshot, &state.names);
                        break Err(format!(
                            "CookBot Fire proofs passed without a named Fire within 2 tiles; evidence={:?}; diagnostic={diagnostic}",
                            state.runner.evidence()
                        ));
                    };
                    let evidence = format!("{:?}", state.runner.evidence());
                    break Ok(json!({
                        "scenario": "cook_bot_fire",
                        "fire_seen_near_player_tick": fire_seen_tick,
                        "runner": evidence,
                        "proofs": [
                            "seeded one Logs and one Tinderbox in the account inventory before Start",
                            "Firemaking XP increased and the seeded Logs were consumed",
                            "Cooking XP increased and cooked salmon appeared",
                        ],
                    }));
                }
                if let Ok(core) = witness.qualify() {
                    let evidence = format!("{:?}", state.runner.evidence());
                    break Ok(json!({
                        "scenario": case,
                        "runner": evidence,
                        "core": core,
                    }));
                }
            }
            RunnerStatus::Seeding | RunnerStatus::Running { .. } | RunnerStatus::Retiring => {}
        }
        if Instant::now() >= outer_deadline {
            let core = accumulated_core(state.witness.as_ref());
            let diagnostic = failure_diagnostic(case, &state.snapshot, &state.names);
            break Err(format!(
                "bounded timeout; runner={:?}; core={core}; diagnostic={diagnostic}",
                state.runner.status()
            ));
        }
        drop(state);
        std::thread::sleep(Duration::from_millis(20));
    };

    play.stop_slot(&account);
    let outcome = outcome?;
    println!("PASS: catalog_boundary_live: {outcome}");
    Ok(())
}

#[test]
#[ignore = "requires LIVE=1, CATALOG_REVISION/ROOT/COMMIT/SCENARIO/NAV_PACK, and local engine"]
fn catalog_boundary_live() {
    if !api::test_support::game_data_available() {
        return;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_cell));
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("FAIL: catalog_boundary_live: {error}");
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("FAIL: catalog_boundary_live: {error:?}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn observation(items: &[(&str, i32)], xp: &[(&str, i32)], chat: &[(i32, &str)]) -> Observation {
        Observation {
            ingame: true,
            scene_state: 2,
            player: Some("catalogtest".into()),
            tile: Some((3220, 3212, 0)),
            combat_level: 0,
            tick: 10,
            bank: BTreeMap::new(),
            bank_ids: BTreeMap::new(),
            bank_open: false,
            bank_loaded: false,
            bank_generation: 0,
            script_lifecycle: None,
            items: items
                .iter()
                .map(|(name, count)| ((*name).to_string(), *count))
                .collect::<BTreeMap<_, _>>(),
            item_ids: BTreeMap::new(),
            levels: [
                ("thieving".to_string(), 99),
                ("hitpoints".to_string(), 99),
                ("magic".to_string(), 99),
                ("fletching".to_string(), 99),
            ]
            .into_iter()
            .collect(),
            effective_levels: [
                ("thieving".to_string(), 99),
                ("hitpoints".to_string(), 99),
                ("magic".to_string(), 99),
                ("fletching".to_string(), 99),
            ]
            .into_iter()
            .collect(),
            xp: xp
                .iter()
                .map(|(name, value)| ((*name).to_string(), *value))
                .collect::<BTreeMap<_, _>>(),
            varps: BTreeMap::new(),
            chat: chat
                .iter()
                .map(|(sequence, text)| (*sequence, (*text).to_string()))
                .collect(),
            loc_facts: Vec::new(),
            npc_facts: Vec::new(),
            magic_tree_ready: false,
            dormant_rocks_seen: false,
            ground_loot: Vec::new(),
            local_in_combat: false,
            taking_damage: false,
            local_target_npc: None,
            local_health: 0,
            local_animation: 0,
            guardian: BoundedGuardian::default(),
            equipment_ids: BTreeMap::new(),
            main_modal: -1,
            widget_ids: BTreeSet::new(),
            shop_open: false,
            shop_stock: Vec::new(),
            main_make_ids: BTreeSet::new(),
            ..Default::default()
        }
    }

    fn observation_ids(item_ids: &[(i32, i32)], bank_ids: &[(i32, i32)], xp: i32) -> Observation {
        let mut observation = observation(&[], &[("fletching", xp)], &[]);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn source_identity_rejects_bytes_that_do_not_match_the_frozen_ledger() {
        let matrix = support_matrix().unwrap();
        let row = ledger_card(
            &matrix,
            "100adccc037d9f6898080e1cad58fcfc43364775",
            274,
            CoreCase::BoneBurier,
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!(
            "catalog-boundary-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join(&row.source_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"not the frozen card").unwrap();

        let error = verify_source_identity(&root, &row).unwrap_err();

        assert!(error.contains("source SHA-256 mismatch"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "live: needs caller-provided frozen rs2b0t checkouts from RS2B0T_CATALOGS_ROOT"]
    fn checked_in_frozen_core_sources_match_both_catalog_ledgers() {
        let Some(_roots) = frozen_catalog_roots() else {
            return;
        };
        let matrix = support_matrix().unwrap();
        for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
            let root = frozen_catalog_root(commit).expect("frozen catalog roots checked");
            let catalog = catalog_ledger(&matrix, commit).unwrap();
            verify_registry_identity(&root, catalog).unwrap();
            for case in [
                CoreCase::BoneBurier,
                CoreCase::ChickenKiller,
                CoreCase::Thiever,
                CoreCase::Alcher,
                CoreCase::BankFletcher,
                CoreCase::DartFletcher,
                CoreCase::HerbCleaner,
                CoreCase::GemCutter,
                CoreCase::DoorOpener,
                CoreCase::GnomeCourse,
                CoreCase::WildyAgility,
                CoreCase::BrimhavenAgility,
                CoreCase::FlaxPicker,
                CoreCase::FlaxAio,
                CoreCase::HerbloreSecondaries,
                CoreCase::ChaosDruid,
                CoreCase::MossGiant,
                CoreCase::HillGiant,
                CoreCase::AutoFighter,
                CoreCase::RockCrab,
                CoreCase::GreenDragon,
                CoreCase::FireGiant,
                CoreCase::ArdyFighter,
            ] {
                let row = ledger_card(&matrix, commit, 274, case).unwrap();
                verify_source_identity(&root, &row).unwrap();
            }
        }
    }

    #[test]
    fn start_baseline_rejects_a_seeded_outcome_without_case_preparation() {
        let baseline = observation(&[("Bones", 0)], &[("prayer", 100)], &[]);

        let error = validate_case_baseline(CoreCase::BoneBurier, &baseline).unwrap_err();

        assert!(error.contains("five Bones"), "{error}");
    }

    #[test]
    fn bone_burier_rejects_first_burial_and_requires_observed_bank_cycle() {
        let baseline = observation(&[("Bones", 5)], &[("prayer", 100)], &[]);
        let first = observation(
            &[("Bones", 4)],
            &[("prayer", 104)],
            &[(2, "You bury the bones.")],
        );
        assert!(witness(CoreCase::BoneBurier, &baseline, [&first])
            .qualify()
            .is_err());
        let empty = observation(&[], &[("prayer", 122)], &[(6, "You bury the bones.")]);
        assert!(witness(CoreCase::BoneBurier, &baseline, [&first, &empty])
            .qualify()
            .is_err());
        let mut opened = empty.clone();
        opened.tile = Some((3092, 3245, 0));
        opened.bank_open = true;
        opened.bank_loaded = true;
        opened.bank_generation = 1;
        opened.bank.insert("Bones".into(), 28);
        let mut withdrawn = opened.clone();
        withdrawn.items.insert("Bones".into(), 28);
        withdrawn.bank.clear();
        let mut buried = withdrawn.clone();
        buried.bank_open = false;
        buried.bank_loaded = false;
        buried.items.insert("Bones".into(), 27);
        buried.xp.insert("prayer".into(), 127);
        buried.chat.push((7, "You bury the bones.".into()));
        let observations = [&first, &empty, &opened, &withdrawn, &buried];
        assert!(witness(CoreCase::BoneBurier, &baseline, observations)
            .qualify()
            .is_ok());
        // An inventory rise without the observed bank transfer is insufficient.
        assert!(witness(
            CoreCase::BoneBurier,
            &baseline,
            [&empty, &withdrawn, &buried]
        )
        .qualify()
        .is_err());
        let mut stale = opened.clone();
        stale.bank_loaded = false;
        assert!(witness(
            CoreCase::BoneBurier,
            &baseline,
            [&empty, &stale, &withdrawn, &buried]
        )
        .qualify()
        .is_err());
        let mut no_consumption = buried.clone();
        no_consumption.items.insert("Bones".into(), 28);
        assert!(witness(
            CoreCase::BoneBurier,
            &baseline,
            [&empty, &opened, &withdrawn, &no_consumption]
        )
        .qualify()
        .is_err());
        let mut no_xp = buried.clone();
        no_xp.xp.insert("prayer".into(), 122);
        assert!(witness(
            CoreCase::BoneBurier,
            &baseline,
            [&empty, &opened, &withdrawn, &no_xp]
        )
        .qualify()
        .is_err());
    }

    #[test]
    fn chicken_killer_requires_combat_xp_and_a_post_start_loot_bury_cycle() {
        let baseline = observation(&[("Bones", 0)], &[("strength", 100), ("prayer", 100)], &[]);
        let looted = observation(&[("Bones", 1)], &[("strength", 104), ("prayer", 100)], &[]);
        let buried = observation(
            &[("Bones", 0)],
            &[("strength", 104), ("prayer", 104)],
            &[(3, "You bury the bones.")],
        );
        let changed = witness(CoreCase::ChickenKiller, &baseline, [&looted, &buried]);
        assert!(changed.qualify().is_ok());

        let preseeded_only = witness(CoreCase::ChickenKiller, &buried, [&buried]);
        assert!(preseeded_only.qualify().is_err());
    }

    fn chicken_bank_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        strength_xp: i32,
    ) -> Observation {
        let mut observation = observation(&[], &[("strength", strength_xp)], &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn chicken_killer_bank_requires_combat_loot_fresh_deposit_return_and_further_work() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(chicken_killer_bank_requires_combat_loot_fresh_deposit_return_and_further_work_checks)
            .expect("spawn the chicken killer checks")
            .join()
            .expect("chicken killer checks");
    }

    fn chicken_killer_bank_requires_combat_loot_fresh_deposit_return_and_further_work_checks() {
        let mut baseline = chicken_bank_obs(FALADOR_CHICKENS, &[], &[], 100);
        assert!(validate_case_baseline(CoreCase::ChickenKillerBank, &baseline).is_err());
        baseline.levels.insert("attack".into(), 30);
        baseline.levels.insert("strength".into(), 30);
        validate_case_baseline(CoreCase::ChickenKillerBank, &baseline).unwrap();

        let looted = chicken_bank_obs(FALADOR_CHICKENS, &[(r289_item_id("bones"), 1)], &[], 104);
        let mut deposited =
            chicken_bank_obs((3012, 3355, 0), &[], &[(r289_item_id("bones"), 1)], 104);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut returned =
            chicken_bank_obs(FALADOR_CHICKENS, &[], &[(r289_item_id("bones"), 1)], 104);
        returned.bank_generation = 2;
        let mut further = chicken_bank_obs(FALADOR_CHICKENS, &[], &[], 108);
        further.bank_generation = 2;

        // No Feather drop is needed for the guaranteed Bones bank trip.
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &deposited, &returned, &further]
        )
        .qualify()
        .is_ok());
        let mut second_deposit = deposited.clone();
        second_deposit.bank_generation = 3;
        let mut second_return = returned.clone();
        second_return.bank_generation = 4;
        second_return.xp.insert("strength".into(), 108);
        let mut after_second_return = further.clone();
        after_second_return.bank_generation = 4;
        after_second_return.xp.insert("strength".into(), 112);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [
                &looted,
                &deposited,
                &returned,
                &second_deposit,
                &second_return,
                &after_second_return
            ]
        )
        .qualify()
        .is_ok());
        after_second_return.xp.insert("strength".into(), 108);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [
                &looted,
                &deposited,
                &returned,
                &second_deposit,
                &second_return,
                &after_second_return
            ]
        )
        .qualify()
        .is_err());
        let mut too_many_trips = vec![looted.clone(), deposited.clone(), returned.clone()];
        for trip in 1..=4 {
            let mut next_deposit = deposited.clone();
            next_deposit.bank_generation = trip * 2 + 1;
            too_many_trips.push(next_deposit);
            let mut next_return = returned.clone();
            next_return.bank_generation = trip * 2 + 2;
            too_many_trips.push(next_return);
        }
        too_many_trips
            .last_mut()
            .unwrap()
            .xp
            .insert("strength".into(), 112);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            too_many_trips.iter()
        )
        .qualify()
        .is_err());
        assert!(witness(CoreCase::ChickenKillerBank, &baseline, [&baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::ChickenKillerBank, &baseline, [&looted])
            .qualify()
            .is_err());
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &deposited, &returned]
        )
        .qualify()
        .is_err());
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut no_fresh_xp = returned.clone();
        no_fresh_xp.item_ids.insert(r289_item_id("bones"), 1);
        no_fresh_xp.item_ids.insert(r289_item_id("feather"), 3);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &deposited, &returned, &no_fresh_xp]
        )
        .qualify()
        .is_err());

        // XP earned before the return cannot qualify as further combat.
        let mut xp_before_return = returned.clone();
        xp_before_return.xp.insert("strength".into(), 108);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &deposited, &xp_before_return, &further]
        )
        .qualify()
        .is_err());

        // A fabricated closed snapshot without a new modal generation is stale.
        let mut unclosed_return = returned.clone();
        unclosed_return.bank_generation = deposited.bank_generation;
        let mut unclosed_further = further.clone();
        unclosed_further.bank_generation = deposited.bank_generation;
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &deposited, &unclosed_return, &unclosed_further]
        )
        .qualify()
        .is_err());

        let xp_only = chicken_bank_obs(FALADOR_CHICKENS, &[], &[], 104);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&xp_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut name_only = looted.clone();
        name_only.item_ids.clear();
        name_only.items.insert("Bones".into(), 1);
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&name_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut stale = deposited.clone();
        stale.bank_loaded = false;
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &stale, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut closed = deposited.clone();
        closed.bank_open = false;
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &closed, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut far = chicken_bank_obs((3185, 3440, 0), &[], &[(r289_item_id("bones"), 1)], 104);
        far.bank_generation = 2;
        let mut further_far = further;
        further_far.tile = Some((3185, 3440, 0));
        assert!(witness(
            CoreCase::ChickenKillerBank,
            &baseline,
            [&looted, &deposited, &far, &further_far]
        )
        .qualify()
        .is_err());

        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("bones"), 1);
        assert!(validate_case_baseline(CoreCase::ChickenKillerBank, &seeded).is_err());

        let lumbridge = chicken_bank_obs((3235, 3295, 0), &[], &[], 100);
        assert!(validate_case_baseline(CoreCase::ChickenKillerBank, &lumbridge).is_err());
        validate_case_baseline(CoreCase::ChickenKiller, &lumbridge).unwrap();
    }

    #[test]
    fn thiever_requires_post_start_xp_and_coin_progress() {
        let baseline = observation(&[("Coins", 0)], &[("thieving", 100)], &[]);
        let after = observation(&[("Coins", 25)], &[("thieving", 108)], &[]);
        let changed = witness(CoreCase::Thiever, &baseline, [&after]);
        assert!(changed.qualify().is_ok());
        let stalled = witness(CoreCase::Thiever, &baseline, [&baseline]);
        assert!(stalled.qualify().is_err(), "no progress must not qualify");
    }

    #[test]
    fn alcher_requires_acquired_fuel_then_consumption_xp_and_coins() {
        let baseline = observation(
            &[("Rune chainbody", 0), ("Nature rune", 0), ("Coins", 0)],
            &[("magic", 10_000)],
            &[],
        );
        let stocked = observation(
            &[("Rune chainbody", 30), ("Nature rune", 200), ("Coins", 0)],
            &[("magic", 10_000)],
            &[],
        );
        let after = observation(
            &[
                ("Rune chainbody", 29),
                ("Nature rune", 199),
                ("Coins", 30_000),
            ],
            &[("magic", 10_065)],
            &[],
        );
        let changed = witness(CoreCase::Alcher, &baseline, [&stocked, &after]);
        assert!(changed.qualify().is_ok());
        let stalled = witness(CoreCase::Alcher, &baseline, [&baseline]);
        assert!(stalled.qualify().is_err(), "no progress must not qualify");
    }

    #[test]
    fn alcher_option_witnesses_reject_seeded_only_and_require_order_and_large_stack() {
        let baseline = observation(
            &[
                ("Rune platebody", 0),
                ("Rune chainbody", 0),
                ("Nature rune", 0),
                ("Coins", 0),
            ],
            &[("magic", 10_000)],
            &[],
        );
        let seeded = observation(
            &[
                ("Rune platebody", 1),
                ("Rune chainbody", 1),
                ("Nature rune", 2),
                ("Coins", 0),
            ],
            &[("magic", 10_000)],
            &[],
        );
        assert!(witness(CoreCase::AlcherOrdered, &seeded, [&seeded])
            .qualify()
            .is_err());

        let plate_only = observation(
            &[
                ("Rune platebody", 1),
                ("Rune chainbody", 0),
                ("Nature rune", 1),
                ("Coins", 0),
            ],
            &[("magic", 10_000)],
            &[],
        );
        let plate_only_after = observation(
            &[
                ("Rune platebody", 0),
                ("Rune chainbody", 0),
                ("Nature rune", 0),
                ("Coins", 1_000),
            ],
            &[("magic", 10_033)],
            &[],
        );
        assert!(witness(
            CoreCase::AlcherOrdered,
            &baseline,
            [&plate_only, &plate_only_after]
        )
        .qualify()
        .is_err());

        let first = observation(
            &[
                ("Rune platebody", 1),
                ("Rune chainbody", 0),
                ("Nature rune", 2),
                ("Coins", 0),
            ],
            &[("magic", 10_000)],
            &[],
        );
        let second = observation(
            &[
                ("Rune platebody", 0),
                ("Rune chainbody", 1),
                ("Nature rune", 1),
                ("Coins", 1_000),
            ],
            &[("magic", 10_033)],
            &[],
        );
        let ordered_after = observation(
            &[
                ("Rune platebody", 0),
                ("Rune chainbody", 0),
                ("Nature rune", 0),
                ("Coins", 2_000),
            ],
            &[("magic", 10_066)],
            &[],
        );
        assert!(witness(
            CoreCase::AlcherOrdered,
            &baseline,
            [&first, &second, &ordered_after]
        )
        .qualify()
        .is_ok());
        assert!(witness(
            CoreCase::AlcherLargeBatch,
            &baseline,
            [&second, &ordered_after]
        )
        .qualify()
        .is_err());

        let large = observation(
            &[
                ("Rune chainbody", 1000),
                ("Nature rune", 1000),
                ("Coins", 0),
            ],
            &[("magic", 10_000)],
            &[],
        );
        let large_after = observation(
            &[
                ("Rune chainbody", 999),
                ("Nature rune", 999),
                ("Coins", 1_000),
            ],
            &[("magic", 10_033)],
            &[],
        );
        assert!(witness(
            CoreCase::AlcherLargeBatch,
            &baseline,
            [&large, &large_after]
        )
        .qualify()
        .is_ok());
    }

    #[test]
    fn bank_fletcher_requires_a_fresh_bank_cycle_and_further_crafting() {
        let baseline = observation(
            &[("Knife", 1), ("Willow logs", 27)],
            &[("fletching", 22_000)],
            &[],
        );
        let after = observation(
            &[("Willow logs", 26), ("Willow shortbow", 1)],
            &[("fletching", 22_033)],
            &[],
        );
        assert!(witness(CoreCase::BankFletcher, &baseline, [&after])
            .qualify()
            .is_err());
        let first_pack = observation(
            &[("Knife", 1), ("Willow shortbow", 27)],
            &[("fletching", 22_899)],
            &[],
        );
        let mut deposited = observation(&[("Knife", 1)], &[("fletching", 22_899)], &[]);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.bank =
            BTreeMap::from([("Willow shortbow".into(), 27), ("Willow logs".into(), 54)]);
        let mut withdrawn = deposited.clone();
        withdrawn.items.insert("Willow logs".into(), 27);
        withdrawn.bank.insert("Willow logs".into(), 27);
        let second_product = observation(
            &[("Knife", 1), ("Willow logs", 26), ("Willow shortbow", 1)],
            &[("fletching", 22_932)],
            &[],
        );
        let sequence = [&first_pack, &deposited, &withdrawn, &second_product];
        assert!(witness(CoreCase::BankFletcher, &baseline, sequence)
            .qualify()
            .is_ok());
        assert!(witness(
            CoreCase::BankFletcher,
            &baseline,
            sequence[..3].iter().copied()
        )
        .qualify()
        .is_err());
        // Stale bank rows and a changed bank session cannot prove transfer.
        deposited.bank_loaded = false;
        assert!(witness(
            CoreCase::BankFletcher,
            &baseline,
            [&first_pack, &deposited, &withdrawn, &second_product]
        )
        .qualify()
        .is_err());
        deposited.bank_loaded = true;
        withdrawn.bank_generation = 2;
        assert!(witness(
            CoreCase::BankFletcher,
            &baseline,
            [&first_pack, &deposited, &withdrawn, &second_product]
        )
        .qualify()
        .is_err());
    }

    #[test]
    fn bank_fletcher_string_requires_exact_ids_and_a_same_generation_bank_cycle() {
        let baseline = observation_ids(&[(60, 2), (1777, 2)], &[], 10_000);
        let first_pair = observation_ids(&[(849, 2)], &[], 10_066);
        let mut deposited = observation_ids(&[], &[(60, 28), (849, 2), (1777, 28)], 10_066);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut withdrawn = observation_ids(
            &[(60, 14), (1777, 14)],
            &[(60, 14), (849, 2), (1777, 14)],
            10_066,
        );
        withdrawn.bank_open = true;
        withdrawn.bank_loaded = true;
        withdrawn.bank_generation = 1;
        let crafted = observation_ids(&[(60, 13), (849, 1), (1777, 13)], &[], 10_099);

        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&first_pair, &deposited, &withdrawn, &crafted]
        )
        .qualify()
        .is_ok());
        assert!(
            witness(CoreCase::BankFletcherString, &baseline, [&baseline])
                .qualify()
                .is_err()
        );
        assert!(
            witness(CoreCase::BankFletcherString, &baseline, [&first_pair])
                .qualify()
                .is_err()
        );

        let mut same_name_only = first_pair.clone();
        same_name_only.item_ids.clear();
        same_name_only.items.insert("Willow shortbow".into(), 2);
        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&same_name_only, &deposited, &withdrawn, &crafted]
        )
        .qualify()
        .is_err());

        let mut stale_deposit = deposited.clone();
        stale_deposit.bank_loaded = false;
        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&first_pair, &stale_deposit, &withdrawn, &crafted]
        )
        .qualify()
        .is_err());
        let mut closed_deposit = deposited.clone();
        closed_deposit.bank_open = false;
        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&first_pair, &closed_deposit, &withdrawn, &crafted]
        )
        .qualify()
        .is_err());
        let mut loading_scene_deposit = deposited.clone();
        loading_scene_deposit.scene_state = 1;
        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&first_pair, &loading_scene_deposit, &withdrawn, &crafted]
        )
        .qualify()
        .is_err());
        let mut detached_deposit = deposited.clone();
        detached_deposit.ingame = false;
        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&first_pair, &detached_deposit, &withdrawn, &crafted]
        )
        .qualify()
        .is_err());

        withdrawn.bank_generation = 2;
        assert!(witness(
            CoreCase::BankFletcherString,
            &baseline,
            [&first_pair, &deposited, &withdrawn, &crafted]
        )
        .qualify()
        .is_err());
    }

    #[test]
    fn bank_fletcher_cut_string_requires_cut_then_bank_then_string_by_id() {
        let mut baseline = observation_ids(&[(1519, 2)], &[], 20_000);
        baseline.items.insert("Knife".into(), 1);
        let cut = observation_ids(&[(60, 2)], &[], 20_066);
        let mut deposited = observation_ids(&[], &[(60, 2), (1777, 28)], 20_066);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut withdrawn = observation_ids(&[(60, 2), (1777, 14)], &[(1777, 14)], 20_066);
        withdrawn.bank_open = true;
        withdrawn.bank_loaded = true;
        withdrawn.bank_generation = 1;
        withdrawn.bank.insert("Knife".into(), 1);
        let finished = observation_ids(&[(849, 2), (1777, 12)], &[], 20_132);

        assert!(witness(
            CoreCase::BankFletcherCutString,
            &baseline,
            [&cut, &deposited, &withdrawn, &finished]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::BankFletcherCutString, &baseline, [&cut])
            .qualify()
            .is_err());
        assert!(witness(
            CoreCase::BankFletcherCutString,
            &baseline,
            [&cut, &withdrawn, &finished]
        )
        .qualify()
        .is_err());
        let mut wrong_id_finished = finished;
        wrong_id_finished.item_ids.remove(&849);
        wrong_id_finished.items.insert("Willow shortbow".into(), 2);
        assert!(witness(
            CoreCase::BankFletcherCutString,
            &baseline,
            [&cut, &deposited, &withdrawn, &wrong_id_finished]
        )
        .qualify()
        .is_err());

        let mut seeded_outcome = baseline.clone();
        seeded_outcome.item_ids.insert(60, 2);
        assert!(validate_case_baseline(CoreCase::BankFletcherCutString, &seeded_outcome).is_err());
    }

    #[test]
    fn remaining_production_options_require_exact_ordered_native_outcomes() {
        if !api::test_support::game_data_available() {
            return;
        }
        let defaults = CoreCase::parse("alcher_defaults").unwrap();
        let mut baseline = alcher_generated_obs(&[], 10_000);
        baseline.bank_generation = 1;
        validate_case_baseline(defaults, &baseline).unwrap();
        let mut withdrawn =
            alcher_generated_obs(&[(856, 1), (r289_item_id("naturerune"), 1)], 10_000);
        withdrawn.bank_generation = 2;
        let mut consumed = alcher_generated_obs(&[(r289_item_id("coins"), 768)], 10_065);
        consumed.bank_generation = 2;
        assert!(witness(defaults, &baseline, [&withdrawn, &consumed])
            .qualify()
            .is_ok());
        assert!(witness(defaults, &baseline, [&withdrawn])
            .qualify()
            .is_err());
        let mut raw = withdrawn.clone();
        raw.item_ids.remove(&856);
        raw.item_ids.insert(855, 1);
        assert!(witness(defaults, &baseline, [&raw, &consumed])
            .qualify()
            .is_err());
        let mut chainbody = withdrawn;
        chainbody.items.insert("Rune chainbody".into(), 1);
        assert!(witness(defaults, &baseline, [&chainbody, &consumed])
            .qualify()
            .is_err());

        for (name, initial, product, first_count, restock) in [
            (
                "bank_fletcher_shafts",
                vec![(1511, 27)],
                52,
                405,
                vec![(1511, 27)],
            ),
            (
                "bank_fletcher_headless",
                vec![(314, 30), (52, 30)],
                53,
                30,
                vec![(314, 60), (52, 60)],
            ),
        ] {
            let case = CoreCase::parse(name).unwrap();
            let mut baseline = observation_ids(&initial, &[], 20_000);
            baseline.tile = Some((3185, 3440, 0));
            baseline.levels.insert("fletching".into(), 1);
            if name == "bank_fletcher_shafts" {
                baseline.items.insert("Knife".into(), 1);
            }
            validate_case_baseline(case, &baseline).unwrap();

            let first = observation_ids(&[(product, first_count)], &[], 20_100);
            let mut deposited = observation_ids(&[], &[(product, first_count)], 20_100);
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            for (id, count) in &restock {
                deposited.bank_ids.insert(*id, *count * 2);
            }
            let mut withdrawn = observation_ids(&restock, &[(product, first_count)], 20_100);
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            for (id, count) in &restock {
                withdrawn.bank_ids.insert(*id, *count);
            }
            let mut further_ids = restock.clone();
            for (_, count) in &mut further_ids {
                *count -= 1;
            }
            further_ids.push((product, 1));
            let further = observation_ids(&further_ids, &[(product, first_count)], 20_101);
            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &further])
                    .qualify()
                    .is_ok()
            );
            assert!(witness(case, &baseline, [&first]).qualify().is_err());
            assert!(witness(case, &baseline, [&first, &deposited, &withdrawn])
                .qualify()
                .is_err());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            let mut seeded_product = baseline.clone();
            seeded_product.item_ids.insert(product, first_count);
            assert!(validate_case_baseline(case, &seeded_product).is_err());
        }
    }

    #[test]
    fn coal_trucks_requires_the_documented_native_combat_level() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut baseline = observation_ids(
            &[
                (steel_pickaxe_id(), 1),
                (r289_item_id("knife"), COAL_BALLAST_KNIVES),
            ],
            &[],
            0,
        );
        baseline.tile = Some(COAL_MINE);
        baseline.levels.insert("mining".into(), 60);
        baseline.effective_levels.insert("mining".into(), 60);
        baseline.combat_level = 54;
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &baseline).is_err());
        baseline.combat_level = 55;
        validate_case_baseline(CoreCase::CoalTrucks, &baseline).unwrap();
        let mut low_base_mining = baseline.clone();
        low_base_mining.levels.insert("mining".into(), 59);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &low_base_mining).is_err());
        let mut low_effective_mining = baseline.clone();
        low_effective_mining
            .effective_levels
            .insert("mining".into(), 59);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &low_effective_mining).is_err());
        let mut steel_pickaxe = baseline.clone();
        steel_pickaxe.item_ids.remove(&r289_item_id("rune_pickaxe"));
        steel_pickaxe.item_ids.insert(1269, 1);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &steel_pickaxe).is_err());
    }

    fn alcher_generated_obs(item_ids: &[(i32, i32)], magic_xp: i32) -> Observation {
        let mut observation = observation(&[], &[("magic", magic_xp)], &[]);
        observation.tile = Some((3185, 3440, 0));
        observation.levels.insert("magic".into(), 55);
        observation.item_ids = item_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn alcher_generated_custom_requires_noted_id_then_exact_consumption() {
        if !api::test_support::game_data_available() {
            return;
        }
        for case in [CoreCase::AlcherCustomAlias, CoreCase::AlcherCustomName] {
            let mut baseline = alcher_generated_obs(&[], 10_000);
            baseline.bank_generation = 1;
            validate_case_baseline(case, &baseline).unwrap();

            let mut withdrawn = alcher_generated_obs(
                &[
                    (r289_item_id("cert_adamant_scimitar"), 1),
                    (r289_item_id("naturerune"), 1),
                ],
                10_000,
            );
            withdrawn.bank_generation = 2;
            let mut consumed = alcher_generated_obs(
                &[(r289_item_id("coins"), ADAMANT_SCIMITAR_ALCH_COINS)],
                10_065,
            );
            consumed.bank_generation = 2;

            assert!(witness(case, &baseline, [&withdrawn, &consumed])
                .qualify()
                .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&withdrawn]).qualify().is_err());

            let mut name_only = withdrawn.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Adamant scimitar".into(), 1);
            name_only.items.insert("Nature rune".into(), 1);
            assert!(witness(case, &baseline, [&name_only, &consumed])
                .qualify()
                .is_err());

            let mut unnoted = withdrawn.clone();
            unnoted
                .item_ids
                .remove(&r289_item_id("cert_adamant_scimitar"));
            unnoted.item_ids.insert(r289_item_id("adamant_scimitar"), 1);
            assert!(witness(case, &baseline, [&unnoted, &consumed])
                .qualify()
                .is_err());

            let mut chainbody = alcher_generated_obs(&[(r289_item_id("naturerune"), 1)], 10_000);
            chainbody.items.insert("Rune chainbody".into(), 1);
            chainbody.items.insert("Nature rune".into(), 1);
            chainbody.bank_generation = 2;
            let mut chainbody_after =
                alcher_generated_obs(&[(r289_item_id("coins"), 30_000)], 10_065);
            chainbody_after.items.insert("Coins".into(), 30_000);
            chainbody_after.bank_generation = 2;
            assert!(witness(case, &baseline, [&chainbody, &chainbody_after])
                .qualify()
                .is_err());

            let mut wrong_coins = consumed.clone();
            wrong_coins.item_ids.insert(r289_item_id("coins"), 30_000);
            assert!(witness(case, &baseline, [&withdrawn, &wrong_coins])
                .qualify()
                .is_err());

            let mut no_bank_session = withdrawn.clone();
            no_bank_session.bank_generation = 1;
            assert!(witness(case, &baseline, [&no_bank_session, &consumed])
                .qualify()
                .is_err());

            let mut seeded_notes = baseline.clone();
            seeded_notes
                .item_ids
                .insert(r289_item_id("cert_adamant_scimitar"), 1);
            assert!(validate_case_baseline(case, &seeded_notes).is_err());
            let mut seeded_coins = baseline.clone();
            seeded_coins
                .item_ids
                .insert(r289_item_id("coins"), ADAMANT_SCIMITAR_ALCH_COINS);
            assert!(validate_case_baseline(case, &seeded_coins).is_err());
        }
    }

    fn alcher_spell_obs(
        item_ids: &[(i32, i32)],
        equipment_ids: &[(i32, i32)],
        magic_xp: i32,
        magic_level: i32,
        attack_level: i32,
    ) -> Observation {
        let mut observation = alcher_generated_obs(item_ids, magic_xp);
        observation.levels.insert("magic".into(), magic_level);
        observation.levels.insert("attack".into(), attack_level);
        observation.equipment_ids = equipment_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn alcher_spell_rows_require_selected_spell_equipment_and_reject_seeded_casts() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut low_base = alcher_spell_obs(&[], &[], 10_000, 25, 1);
        low_base.bank_generation = 1;
        validate_case_baseline(CoreCase::AlcherLow, &low_base).unwrap();

        let mut withdrawn = alcher_spell_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 10),
                (r289_item_id("naturerune"), 10),
            ],
            &[],
            10_000,
            25,
            1,
        );
        withdrawn.bank_generation = 2;
        let mut low_cast = alcher_spell_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 9),
                (r289_item_id("naturerune"), 9),
                (r289_item_id("coins"), RUNE_CHAINBODY_LOW_ALCH_COINS),
            ],
            &[(r289_item_id("staff_of_fire"), 1)],
            10_000 + LOW_ALCH_MAGIC_XP,
            25,
            1,
        );
        low_cast.bank_generation = 2;
        assert!(
            witness(CoreCase::AlcherLow, &low_base, [&withdrawn, &low_cast])
                .qualify()
                .is_ok()
        );

        let mut high_cast = alcher_spell_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 9),
                (r289_item_id("naturerune"), 9),
                (r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS),
            ],
            &[(r289_item_id("staff_of_fire"), 1)],
            10_000 + HIGH_ALCH_MAGIC_XP,
            25,
            1,
        );
        high_cast.bank_generation = 2;
        assert!(
            witness(CoreCase::AlcherLow, &low_base, [&withdrawn, &high_cast])
                .qualify()
                .is_err(),
            "High 65 XP / 30000 coins must not pass the Low row"
        );
        assert!(witness(CoreCase::AlcherLow, &low_base, [&low_base])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::AlcherLow, &low_base, [&withdrawn])
            .qualify()
            .is_err());

        let mut seeded = low_base;
        seeded
            .item_ids
            .insert(r289_item_id("cert_rune_chainbody"), 10);
        seeded.item_ids.insert(r289_item_id("naturerune"), 10);
        seeded
            .item_ids
            .insert(r289_item_id("coins"), RUNE_CHAINBODY_LOW_ALCH_COINS);
        seeded.xp.insert("magic".into(), 10_000 + LOW_ALCH_MAGIC_XP);
        seeded
            .equipment_ids
            .insert(r289_item_id("staff_of_fire"), 1);
        assert!(validate_case_baseline(CoreCase::AlcherLow, &seeded).is_err());
        assert!(
            witness(CoreCase::AlcherLow, &seeded, [&seeded])
                .qualify()
                .is_err(),
            "a seeded baseline cannot count as a cast"
        );

        let mut staff_base = alcher_spell_obs(&[], &[], 10_000, 70, 40);
        staff_base.bank_generation = 1;
        validate_case_baseline(CoreCase::AlcherFireBattlestaff, &staff_base).unwrap();
        let mut staff_withdrawn = alcher_spell_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 8),
                (r289_item_id("naturerune"), 8),
            ],
            &[],
            10_000,
            70,
            40,
        );
        staff_withdrawn.bank_generation = 2;
        let mut staff_cast = alcher_spell_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 7),
                (r289_item_id("naturerune"), 7),
                (r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS),
            ],
            &[(r289_item_id("fire_battlestaff"), 1)],
            10_000 + HIGH_ALCH_MAGIC_XP,
            70,
            40,
        );
        staff_cast.bank_generation = 2;
        assert!(witness(
            CoreCase::AlcherFireBattlestaff,
            &staff_base,
            [&staff_withdrawn, &staff_cast]
        )
        .qualify()
        .is_ok());

        let mut wrong_staff = staff_cast.clone();
        wrong_staff.equipment_ids.clear();
        wrong_staff
            .equipment_ids
            .insert(r289_item_id("staff_of_fire"), 1);
        assert!(
            witness(
                CoreCase::AlcherFireBattlestaff,
                &staff_base,
                [&staff_withdrawn, &wrong_staff]
            )
            .qualify()
            .is_err(),
            "Staff of fire must not pass the Fire battlestaff row"
        );
        let mut no_staff = staff_cast;
        no_staff.equipment_ids.clear();
        assert!(witness(
            CoreCase::AlcherFireBattlestaff,
            &staff_base,
            [&staff_withdrawn, &no_staff]
        )
        .qualify()
        .is_err());

        let mut worn_at_start = staff_base.clone();
        worn_at_start
            .equipment_ids
            .insert(r289_item_id("fire_battlestaff"), 1);
        assert!(validate_case_baseline(CoreCase::AlcherFireBattlestaff, &worn_at_start).is_err());
        let mut low_magic = staff_base.clone();
        low_magic.levels.insert("magic".into(), 54);
        assert!(validate_case_baseline(CoreCase::AlcherFireBattlestaff, &low_magic).is_err());
        let mut low_attack = staff_base.clone();
        low_attack.levels.insert("attack".into(), 29);
        assert!(validate_case_baseline(CoreCase::AlcherFireBattlestaff, &low_attack).is_err());
        let mut banked_staff = staff_base;
        banked_staff
            .item_ids
            .insert(r289_item_id("fire_battlestaff"), 1);
        assert!(validate_case_baseline(CoreCase::AlcherFireBattlestaff, &banked_staff).is_err());
    }

    fn swarm_npc(targeting: bool) -> BoundedNpc {
        BoundedNpc {
            index: 0,
            name: Some("Swarm".into()),
            health: 10,
            total_health: 10,
            animation: 0,
            in_combat: targeting,
            targeting_local: targeting,
            tile: (3185, 3440, 0),
            distance: 0,
        }
    }

    fn swarm_obs(
        item_ids: &[(i32, i32)],
        magic_xp: i32,
        taking_damage: bool,
        targeting: bool,
        hold: bool,
    ) -> Observation {
        let mut observation = alcher_spell_obs(
            item_ids,
            &[(r289_item_id("staff_of_fire"), 1)],
            magic_xp,
            70,
            1,
        );
        observation.taking_damage = taking_damage;
        if targeting {
            observation.npc_facts = vec![swarm_npc(true)];
        }
        if hold {
            observation.guardian = BoundedGuardian {
                kind: Some("evade".into()),
                name: Some("Swarm".into()),
                ours: true,
                hold: true,
            };
        }
        observation
    }

    fn swarm_at(mut observation: Observation, tile: (i32, i32, i32)) -> Observation {
        observation.tile = Some(tile);
        observation
    }

    #[test]
    fn alcher_swarm_drain_requires_ordered_hit_guardian_resume_and_poor_consumption() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(
                alcher_swarm_drain_requires_ordered_hit_guardian_resume_and_poor_consumption_checks,
            )
            .expect("spawn the Alcher swarm checks")
            .join()
            .expect("Alcher swarm checks");
    }

    fn alcher_swarm_drain_requires_ordered_hit_guardian_resume_and_poor_consumption_checks() {
        let case = CoreCase::parse("alcher_swarm_drain").expect("swarm core case");
        let mut baseline = alcher_spell_obs(&[], &[], 10_000, 70, 1);
        baseline.bank_generation = 1;
        validate_case_baseline(case, &baseline).unwrap();

        let bank = VARROCK_WEST_BANK;
        let flee = (bank.0, bank.1 - 12, bank.2);
        let mut withdrawn = swarm_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 20),
                (r289_item_id("naturerune"), 20),
            ],
            10_000,
            false,
            false,
            false,
        );
        withdrawn.equipment_ids.clear();
        withdrawn.bank_generation = 2;
        let first = swarm_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 19),
                (r289_item_id("naturerune"), 19),
                (r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS),
            ],
            10_000 + HIGH_ALCH_MAGIC_XP,
            false,
            false,
            false,
        );
        let mut hit = first.clone();
        hit.taking_damage = true;
        hit.npc_facts = vec![swarm_npc(true)];
        let mut hold = hit.clone();
        hold.guardian = BoundedGuardian {
            kind: Some("evade".into()),
            name: Some("Swarm".into()),
            ours: true,
            hold: true,
        };
        let fled = swarm_at(hold.clone(), flee);
        let mut released = swarm_at(hold.clone(), bank);
        released.taking_damage = false;
        released.npc_facts.clear();
        released.guardian = BoundedGuardian::default();
        let further = swarm_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 0),
                (r289_item_id("naturerune"), 0),
                (r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS * 20),
            ],
            10_000 + HIGH_ALCH_MAGIC_XP * 20,
            false,
            false,
            false,
        );
        let mut retired = further.clone();
        retired.bank_open = true;
        retired.bank_loaded = true;
        retired.bank_generation = 3;
        let mut poor_out = retired.clone();
        poor_out.bank_open = false;
        poor_out.bank_loaded = false;
        poor_out
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 8);
        poor_out.item_ids.insert(r289_item_id("naturerune"), 8);
        let mut poor_cast = poor_out.clone();
        poor_cast
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 7);
        poor_cast.item_ids.insert(r289_item_id("naturerune"), 7);
        poor_cast.item_ids.insert(
            r289_item_id("coins"),
            RUNE_CHAINBODY_HIGH_ALCH_COINS * 20 + YEW_LONGBOW_ALCH_COINS,
        );
        poor_cast.xp.insert(
            "magic".into(),
            10_000 + HIGH_ALCH_MAGIC_XP * 20 + HIGH_ALCH_MAGIC_XP,
        );

        assert!(witness(
            case,
            &baseline,
            [
                &withdrawn, &first, &hit, &hold, &fled, &released, &further, &retired, &poor_out,
                &poor_cast
            ]
        )
        .qualify()
        .is_ok());

        let mut released_away = swarm_at(hold.clone(), flee);
        released_away.taking_damage = false;
        released_away.npc_facts.clear();
        released_away.guardian = BoundedGuardian::default();
        let further_away = swarm_at(further.clone(), flee);
        let retired_home = swarm_at(retired.clone(), bank);
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released_away,
                    &further_away,
                    &retired_home,
                    &poor_out,
                    &poor_cast
                ]
            )
            .qualify()
            .is_ok(),
            "native release away from bank, then exact remaining rich casts, then bank return must qualify"
        );

        let mut notes_first = retired.clone();
        notes_first
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 8);
        notes_first.item_ids.remove(&r289_item_id("naturerune"));
        notes_first.item_ids.remove(&r289_item_id("coins"));
        notes_first.bank_ids.insert(r289_item_id("naturerune"), 180);
        notes_first
            .bank_ids
            .insert(r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS * 20);
        let mut runes_second = notes_first.clone();
        runes_second.item_ids.insert(r289_item_id("naturerune"), 8);
        runes_second
            .bank_ids
            .insert(r289_item_id("naturerune"), 172);
        let mut restock_closed = runes_second.clone();
        restock_closed.bank_open = false;
        restock_closed.bank_loaded = false;
        restock_closed.bank_ids.clear();
        let mut staged_cast = restock_closed.clone();
        staged_cast
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 7);
        staged_cast.item_ids.insert(r289_item_id("naturerune"), 7);
        staged_cast
            .item_ids
            .insert(r289_item_id("coins"), YEW_LONGBOW_ALCH_COINS);
        staged_cast.xp.insert(
            "magic".into(),
            10_000 + HIGH_ALCH_MAGIC_XP * 20 + HIGH_ALCH_MAGIC_XP,
        );
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &further,
                    &retired,
                    &notes_first,
                    &runes_second,
                    &restock_closed,
                    &staged_cast
                ]
            )
            .qualify()
            .is_ok(),
            "notes-first then Nature fuel then close then exact poor cast must qualify"
        );

        let first_only = witness(case, &baseline, [&withdrawn, &first]);
        let first_only_error = first_only
            .qualify()
            .expect_err("first cast alone must not qualify");
        assert!(
            first_only_error.contains("\"firstcast\":true"),
            "{first_only_error}"
        );
        assert!(
            first_only_error.contains("\"swarm_hit\":false"),
            "{first_only_error}"
        );
        assert!(
            first_only_error.contains("\"guardianhold\":false"),
            "{first_only_error}"
        );
        assert!(
            first_only_error.contains("\"poor\":false"),
            "{first_only_error}"
        );
        let mut spawn_only = first.clone();
        spawn_only.npc_facts = vec![swarm_npc(true)];
        assert!(
            witness(case, &baseline, [&withdrawn, &first, &spawn_only])
                .qualify()
                .is_err(),
            "spawn without a positive hit must not qualify"
        );
        let mut xp_only = baseline.clone();
        xp_only
            .xp
            .insert("magic".into(), 10_000 + HIGH_ALCH_MAGIC_XP);
        assert!(
            witness(case, &baseline, [&xp_only]).qualify().is_err(),
            "XP only must not qualify"
        );
        let mut chat_only = first.clone();
        chat_only.chat.push((1, "random event: Swarm".into()));
        assert!(
            witness(case, &baseline, [&withdrawn, &first, &chat_only])
                .qualify()
                .is_err(),
            "log/chat text must not qualify"
        );
        let mut hold_without_hit = first.clone();
        hold_without_hit.guardian = BoundedGuardian {
            kind: Some("evade".into()),
            name: Some("Swarm".into()),
            ours: true,
            hold: true,
        };
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hold_without_hit,
                    &released,
                    &further,
                    &retired,
                    &poor_out,
                    &poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "guardian without a targeted positive hit must not qualify"
        );
        assert!(
            witness(
                case,
                &baseline,
                [&withdrawn, &first, &hit, &hold, &fled, &released, &further]
            )
            .qualify()
            .is_err(),
            "further cast before rich retire and poor consumption must not qualify"
        );
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn, &first, &hit, &hold, &fled, &released, &further, &retired,
                    &poor_out
                ]
            )
            .qualify()
            .is_err(),
            "poor withdrawal without consumption must not qualify"
        );
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &further,
                    &retired,
                    &notes_first,
                    &runes_second,
                    &restock_closed
                ]
            )
            .qualify()
            .is_err(),
            "complete poor restock without an actual bank-closed cast must not qualify"
        );
        let mut fuel_missing_closed = notes_first.clone();
        fuel_missing_closed.bank_open = false;
        fuel_missing_closed.bank_loaded = false;
        fuel_missing_closed.bank_ids.clear();
        let mut fuel_missing_cast = fuel_missing_closed.clone();
        fuel_missing_cast
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 7);
        fuel_missing_cast
            .item_ids
            .insert(r289_item_id("coins"), YEW_LONGBOW_ALCH_COINS);
        fuel_missing_cast.xp.insert(
            "magic".into(),
            10_000 + HIGH_ALCH_MAGIC_XP * 20 + HIGH_ALCH_MAGIC_XP,
        );
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &further,
                    &retired,
                    &notes_first,
                    &fuel_missing_closed,
                    &fuel_missing_cast
                ]
            )
            .qualify()
            .is_err(),
            "noted poor without Nature fuel must not freeze a consumption baseline"
        );
        let mut dropped = restock_closed.clone();
        dropped.item_ids.insert(r289_item_id("cert_yew_longbow"), 0);
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &further,
                    &retired,
                    &notes_first,
                    &runes_second,
                    &restock_closed,
                    &dropped
                ]
            )
            .qualify()
            .is_err(),
            "dropping restocked poor notes must not qualify as a cast"
        );
        let mut deposited = runes_second.clone();
        deposited
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 0);
        deposited
            .bank_ids
            .insert(r289_item_id("cert_yew_longbow"), 8);
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &further,
                    &retired,
                    &notes_first,
                    &runes_second,
                    &deposited
                ]
            )
            .qualify()
            .is_err(),
            "depositing restocked poor notes must not qualify as a cast"
        );
        let mut further_before_release = first.clone();
        further_before_release
            .item_ids
            .insert(r289_item_id("cert_rune_chainbody"), 18);
        further_before_release
            .item_ids
            .insert(r289_item_id("naturerune"), 18);
        further_before_release
            .item_ids
            .insert(r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS * 2);
        further_before_release
            .xp
            .insert("magic".into(), 10_000 + HIGH_ALCH_MAGIC_XP * 2);
        assert!(
            witness(
                case,
                &baseline,
                [&withdrawn, &first, &hit, &hold, &further_before_release]
            )
            .qualify()
            .is_err(),
            "further cast before release must not qualify"
        );

        let extra_before_hit = swarm_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 18),
                (r289_item_id("naturerune"), 18),
                (r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS * 2),
            ],
            10_000 + HIGH_ALCH_MAGIC_XP * 2,
            false,
            false,
            false,
        );
        let mut extra_hit = extra_before_hit.clone();
        extra_hit.taking_damage = true;
        extra_hit.npc_facts = vec![swarm_npc(true)];
        let mut extra_hold = extra_hit.clone();
        extra_hold.guardian = BoundedGuardian {
            kind: Some("evade".into()),
            name: Some("Swarm".into()),
            ours: true,
            hold: true,
        };
        let mut extra_released = extra_hold.clone();
        extra_released.taking_damage = false;
        extra_released.npc_facts.clear();
        extra_released.guardian = BoundedGuardian::default();
        let mut extra_retired = extra_released.clone();
        extra_retired.bank_open = true;
        extra_retired.bank_loaded = true;
        extra_retired.bank_generation = 3;
        extra_retired
            .item_ids
            .insert(r289_item_id("cert_rune_chainbody"), 0);
        extra_retired
            .item_ids
            .insert(r289_item_id("naturerune"), 18);
        let mut extra_poor_out = extra_retired.clone();
        extra_poor_out.bank_open = false;
        extra_poor_out.bank_loaded = false;
        extra_poor_out
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 8);
        let mut extra_poor_cast = extra_poor_out.clone();
        extra_poor_cast
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 7);
        extra_poor_cast
            .item_ids
            .insert(r289_item_id("naturerune"), 17);
        extra_poor_cast.item_ids.insert(
            r289_item_id("coins"),
            RUNE_CHAINBODY_HIGH_ALCH_COINS * 2 + YEW_LONGBOW_ALCH_COINS,
        );
        extra_poor_cast.xp.insert(
            "magic".into(),
            10_000 + HIGH_ALCH_MAGIC_XP * 2 + HIGH_ALCH_MAGIC_XP,
        );
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &extra_before_hit,
                    &extra_hit,
                    &extra_hold,
                    &extra_released,
                    &extra_retired,
                    &extra_poor_out,
                    &extra_poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "extra cast before the event with no movement and no post-release cast must not qualify"
        );

        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn, &first, &hit, &hold, &released, &further, &retired, &poor_out,
                    &poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "evade hold without flee displacement must not qualify"
        );

        let mut held_through = fled.clone();
        held_through.item_ids = further.item_ids.clone();
        held_through.xp = further.xp;
        let mut held_retired = retired;
        held_retired.guardian = hold.guardian.clone();
        held_retired.taking_damage = true;
        let mut held_poor_out = poor_out.clone();
        held_poor_out.guardian = hold.guardian.clone();
        let mut held_poor_cast = poor_cast.clone();
        held_poor_cast.guardian = hold.guardian.clone();
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &held_through,
                    &held_retired,
                    &held_poor_out,
                    &held_poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "hold-only without native release must not qualify"
        );

        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released_away,
                    &retired_home,
                    &poor_out,
                    &poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "release away from bank without a post-release cast must not qualify"
        );

        let mut drop_notes = released.clone();
        drop_notes
            .item_ids
            .insert(r289_item_id("cert_rune_chainbody"), 0);
        let mut drop_retired = drop_notes.clone();
        drop_retired.bank_open = true;
        drop_retired.bank_loaded = true;
        drop_retired.bank_generation = 3;
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &drop_notes,
                    &drop_retired,
                    &poor_out,
                    &poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "dropping remaining notes without a post-release cast must not qualify"
        );

        let partial = swarm_obs(
            &[
                (r289_item_id("cert_rune_chainbody"), 18),
                (r289_item_id("naturerune"), 18),
                (r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS * 2),
            ],
            10_000 + HIGH_ALCH_MAGIC_XP * 2,
            false,
            false,
            false,
        );
        let mut partial_retired = partial.clone();
        partial_retired.bank_open = true;
        partial_retired.bank_loaded = true;
        partial_retired.bank_generation = 3;
        partial_retired
            .item_ids
            .insert(r289_item_id("cert_rune_chainbody"), 0);
        let mut partial_poor_out = partial_retired.clone();
        partial_poor_out.bank_open = false;
        partial_poor_out.bank_loaded = false;
        partial_poor_out
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 8);
        partial_poor_out
            .item_ids
            .insert(r289_item_id("naturerune"), 18);
        let mut partial_poor_cast = partial_poor_out.clone();
        partial_poor_cast
            .item_ids
            .insert(r289_item_id("cert_yew_longbow"), 7);
        partial_poor_cast
            .item_ids
            .insert(r289_item_id("naturerune"), 17);
        partial_poor_cast.item_ids.insert(
            r289_item_id("coins"),
            RUNE_CHAINBODY_HIGH_ALCH_COINS * 2 + YEW_LONGBOW_ALCH_COINS,
        );
        partial_poor_cast.xp.insert(
            "magic".into(),
            10_000 + HIGH_ALCH_MAGIC_XP * 2 + HIGH_ALCH_MAGIC_XP,
        );
        assert!(
            witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &first,
                    &hit,
                    &hold,
                    &fled,
                    &released,
                    &partial,
                    &partial_retired,
                    &partial_poor_out,
                    &partial_poor_cast
                ]
            )
            .qualify()
            .is_err(),
            "one post-release cast then dropping remaining notes must not prove rich retirement"
        );

        let mut seeded = baseline;
        seeded
            .item_ids
            .insert(r289_item_id("cert_rune_chainbody"), 20);
        seeded.item_ids.insert(r289_item_id("naturerune"), 20);
        seeded
            .item_ids
            .insert(r289_item_id("coins"), RUNE_CHAINBODY_HIGH_ALCH_COINS);
        seeded
            .xp
            .insert("magic".into(), 10_000 + HIGH_ALCH_MAGIC_XP);
        seeded
            .equipment_ids
            .insert(r289_item_id("staff_of_fire"), 1);
        assert!(validate_case_baseline(case, &seeded).is_err());
        assert!(
            witness(case, &seeded, [&seeded]).qualify().is_err(),
            "a seeded baseline cannot count as a cast"
        );
    }

    fn dart_obs(item_ids: &[(i32, i32)], fletching_xp: i32) -> Observation {
        let mut observation = observation(&[], &[("fletching", fletching_xp)], &[]);
        observation.item_ids = item_ids.iter().copied().collect();
        observation
    }

    fn herb_obs(item_ids: &[(i32, i32)], bank_ids: &[(i32, i32)], herblore_xp: i32) -> Observation {
        let mut observation = observation(&[], &[("herblore", herblore_xp)], &[]);
        observation.tile = Some((3185, 3440, 0));
        observation.levels.insert("herblore".into(), 5);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    fn native_script_stop(reason: &str) -> script::ScriptLifecycleReceipt {
        let source = format!(
            r#"
import {{ ScriptRunner }} from '../../runtime/ScriptRunner.js';
export default class NativeStop extends LoopingBot {{
    loop() {{ ScriptRunner.stop({reason:?}); }}
}}
"#
        );
        let mut slot = script::SlotScript::new();
        slot.bind_surface_factory(Arc::new(script_js::surface::JsSurfaceFactory));
        let prepared = script_js::prepare_raw_origin_for_test("bot.js", &source, &[])
            .expect("compatibility stop fixture prepares");
        slot.start_surface(script::surface::SurfaceStart {
            card: Arc::new(script_js::surface::JsStartCard {
                card_name: "NativeStop".into(),
                source: prepared.js.into(),
                checked: prepared.checked,
                siblings: Arc::from([]),
            }),
            settings_bag: None,
            game_data: None,
            named_banks: Arc::new(api::named_banks::NamedBankFacts::empty()),
            loadouts: Arc::from([]),
            wilderness_rules: script::surface::no_wilderness(),
        })
        .unwrap();
        let mut client = client::client::Client::new(client::client::ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: "/tmp".into(),
            members: true,
            lowmem: true,
        });
        let mut ctx = script::ScriptCtx {
            driver: &mut client,
            tick: 1,
            here: None,
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: None,
            obj_names: None,
            compiled: script::CompiledTick::default(),
        };
        // Isolate setup (V8 platform + compile) is the slow part under load:
        // it shares nothing with the stop tick. Wait for the real Starting →
        // Running transition on its own bounded deadline (steady-state setup
        // is well under a second; the wait exits the moment the slot runs),
        // then give the stop tick itself a fresh, tight deadline.
        let setup_deadline = Instant::now() + Duration::from_secs(30);
        while slot.state() == script::RunState::Starting && slot.lifecycle_receipt().is_none() {
            slot.on_game_tick(&mut ctx);
            slot.drain_logs();
            if Instant::now() >= setup_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let stop_deadline = Instant::now() + Duration::from_secs(10);
        while (slot.state() == script::RunState::Running
            || slot.state() == script::RunState::Starting)
            && slot.lifecycle_receipt().is_none()
        {
            slot.on_game_tick(&mut ctx);
            slot.drain_logs();
            if Instant::now() >= stop_deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        slot.lifecycle_receipt().unwrap_or_else(|| {
            panic!(
                "native ScriptRunner.stop did not publish a lifecycle receipt: state={:?} error={:?}",
                slot.state(),
                slot.last_error()
            )
        })
    }

    fn gem_obs(item_ids: &[(i32, i32)], bank_ids: &[(i32, i32)], crafting_xp: i32) -> Observation {
        let mut observation = observation(&[], &[("crafting", crafting_xp)], &[]);
        observation.tile = Some((3185, 3440, 0));
        observation.levels.insert("crafting".into(), 20);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn dart_fletcher_requires_two_observed_actions_and_both_inputs() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (case, tips, product, wrong) in [
            (
                CoreCase::DartFletcher,
                r289_item_id("bronze_dart_tip"),
                r289_item_id("bronze_dart"),
                r289_item_id("iron_dart"),
            ),
            (
                CoreCase::DartFletcherIron,
                r289_item_id("iron_dart_tip"),
                r289_item_id("iron_dart"),
                r289_item_id("bronze_dart"),
            ),
        ] {
            let baseline = dart_obs(&[(tips, 100), (r289_item_id("feather"), 100)], 10_000);
            validate_case_baseline(case, &baseline).unwrap();

            let first = dart_obs(
                &[(tips, 90), (r289_item_id("feather"), 90), (product, 10)],
                10_018,
            );
            let further = dart_obs(
                &[(tips, 80), (r289_item_id("feather"), 80), (product, 20)],
                10_036,
            );
            assert!(witness(case, &baseline, [&first, &further])
                .qualify()
                .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&first]).qualify().is_err());

            let xp_only = dart_obs(&[(tips, 100), (r289_item_id("feather"), 100)], 10_018);
            assert!(witness(case, &baseline, [&xp_only, &xp_only])
                .qualify()
                .is_err());

            let mut name_only = first.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Bronze dart".into(), 10);
            name_only.items.insert("Iron dart".into(), 10);
            let mut name_only_further = further.clone();
            name_only_further.item_ids.clear();
            name_only_further.items.insert("Bronze dart".into(), 20);
            assert!(witness(case, &baseline, [&name_only, &name_only_further])
                .qualify()
                .is_err());

            let wrong_tier = dart_obs(
                &[(tips, 90), (r289_item_id("feather"), 90), (wrong, 10)],
                10_018,
            );
            let wrong_further = dart_obs(
                &[(tips, 80), (r289_item_id("feather"), 80), (wrong, 20)],
                10_036,
            );
            assert!(witness(case, &baseline, [&wrong_tier, &wrong_further])
                .qualify()
                .is_err());

            let no_tips = dart_obs(
                &[(tips, 100), (r289_item_id("feather"), 90), (product, 10)],
                10_018,
            );
            let no_tips_further = dart_obs(
                &[(tips, 100), (r289_item_id("feather"), 80), (product, 20)],
                10_036,
            );
            assert!(witness(case, &baseline, [&no_tips, &no_tips_further])
                .qualify()
                .is_err());

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(product, 10);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    #[test]
    fn herb_cleaner_requires_deposit_restock_and_exact_unid_ids() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (case, named) in [
            (CoreCase::HerbCleaner, false),
            (CoreCase::HerbCleanerNamed, true),
        ] {
            let mut baseline = herb_obs(&[], &[(r289_item_id("unidentified_guam"), 30)], 1_000);
            if named {
                baseline
                    .bank_ids
                    .insert(r289_item_id("unidentified_marentill"), 4);
            }
            validate_case_baseline(case, &baseline).unwrap();

            let first = herb_obs(&[(r289_item_id("guam_leaf"), 28)], &[], 1_070);
            let mut deposited = herb_obs(
                &[],
                &[
                    (r289_item_id("guam_leaf"), 28),
                    (r289_item_id("unidentified_guam"), 2),
                    (
                        r289_item_id("unidentified_marentill"),
                        if named { 4 } else { 0 },
                    ),
                ],
                1_070,
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut withdrawn = herb_obs(
                &[(r289_item_id("unidentified_guam"), 2)],
                &[
                    (r289_item_id("guam_leaf"), 28),
                    (
                        r289_item_id("unidentified_marentill"),
                        if named { 4 } else { 0 },
                    ),
                ],
                1_070,
            );
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            let cleaned = herb_obs(&[(r289_item_id("guam_leaf"), 2)], &[], 1_075);

            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &cleaned])
                    .qualify()
                    .is_ok()
            );
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&first]).qualify().is_err());
            assert!(witness(case, &baseline, [&first, &deposited, &withdrawn])
                .qualify()
                .is_err());

            let mut name_only = first.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Guam leaf".into(), 28);
            assert!(witness(
                case,
                &baseline,
                [&name_only, &deposited, &withdrawn, &cleaned]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(
                witness(case, &baseline, [&first, &stale, &withdrawn, &cleaned])
                    .qualify()
                    .is_err()
            );
            let mut closed_deposit = deposited.clone();
            closed_deposit.bank_open = false;
            assert!(witness(
                case,
                &baseline,
                [&first, &closed_deposit, &withdrawn, &cleaned]
            )
            .qualify()
            .is_err());
            withdrawn.bank_generation = 2;
            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &cleaned])
                    .qualify()
                    .is_err()
            );
            withdrawn.bank_generation = 1;

            if named {
                let mut took_filter = withdrawn.clone();
                took_filter
                    .item_ids
                    .insert(r289_item_id("unidentified_marentill"), 4);
                took_filter
                    .bank_ids
                    .insert(r289_item_id("unidentified_marentill"), 0);
                assert!(witness(
                    case,
                    &baseline,
                    [&first, &deposited, &took_filter, &cleaned]
                )
                .qualify()
                .is_err());
            }

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(r289_item_id("guam_leaf"), 28);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    #[test]
    fn herb_cleaner_empty_bank_requires_cleaning_fresh_exhaustion_and_script_stop() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::parse("herb_cleaner_empty_bank").expect("empty-bank core case");
        let mut baseline = herb_obs(&[], &[(r289_item_id("unidentified_guam"), 20)], 1_000);
        baseline.levels.insert("herblore".into(), 20);
        baseline.bank_open = true;
        baseline.bank_loaded = true;
        baseline.bank_generation = 7;
        validate_case_baseline(case, &baseline).unwrap();

        let mut closed_without_receipt = baseline.clone();
        closed_without_receipt.bank_open = false;
        closed_without_receipt.bank_loaded = false;
        closed_without_receipt.bank_ids.clear();
        closed_without_receipt.bank_generation = 8;
        assert!(validate_case_baseline(case, &closed_without_receipt).is_err());

        let cleaned = herb_obs(&[(r289_item_id("guam_leaf"), 20)], &[], 1_050);
        let mut exhausted = cleaned.clone();
        exhausted.bank_open = true;
        exhausted.bank_loaded = true;
        exhausted.bank_generation = 8;
        let bank_trip_stop = native_script_stop(HERB_CLEANER_BANK_TRIP_STOP_REASON);
        assert_eq!(bank_trip_stop.state, script::ScriptTerminalState::Stopped);
        assert_eq!(bank_trip_stop.reason, HERB_CLEANER_BANK_TRIP_STOP_REASON);

        let mut complete = witness(case, &baseline, [&cleaned, &exhausted]);
        complete.observe_script_lifecycle(bank_trip_stop.clone());
        let bank_trip_evidence = complete.qualify().unwrap();
        assert_eq!(
            bank_trip_evidence["herb_cleaner_empty_cycle"]["stop_kind"],
            "bank_trip_no_eligible_herbs"
        );

        let loop_stop = script::ScriptLifecycleReceipt {
            reason: HERB_CLEANER_EMPTY_STOP_REASON.into(),
            ..bank_trip_stop
        };
        let mut loop_complete = witness(case, &baseline, [&cleaned, &exhausted]);
        loop_complete.observe_script_lifecycle(loop_stop);
        let loop_evidence = loop_complete.qualify().unwrap();
        assert_eq!(
            loop_evidence["herb_cleaner_empty_cycle"]["stop_kind"],
            "loop_exhausted"
        );

        let mut empty_seed = baseline.clone();
        empty_seed.bank_ids.clear();
        assert!(validate_case_baseline(case, &empty_seed).is_err());

        let mut empty_without_cleaning = herb_obs(&[], &[], 1_000);
        empty_without_cleaning.bank_open = true;
        empty_without_cleaning.bank_loaded = true;
        empty_without_cleaning.bank_generation = 8;
        let mut no_cleaning = witness(case, &baseline, [&empty_without_cleaning]);
        no_cleaning.observe_script_lifecycle(bank_trip_stop.clone());
        assert!(no_cleaning.qualify().is_err());

        let mut stale = exhausted.clone();
        stale.bank_generation = baseline.bank_generation;
        let mut stale_witness = witness(case, &baseline, [&cleaned, &stale]);
        stale_witness.observe_script_lifecycle(bank_trip_stop.clone());
        assert!(stale_witness.qualify().is_err());

        let mut guam_remains = exhausted.clone();
        guam_remains
            .bank_ids
            .insert(r289_item_id("unidentified_guam"), 1);
        let mut stocked_witness = witness(case, &baseline, [&cleaned, &guam_remains]);
        stocked_witness.observe_script_lifecycle(bank_trip_stop.clone());
        assert!(stocked_witness.qualify().is_err());

        let mut marrentill_remains = exhausted.clone();
        marrentill_remains
            .bank_ids
            .insert(r289_item_id("unidentified_marentill"), 1);
        let mut marrentill_witness = witness(case, &baseline, [&cleaned, &marrentill_remains]);
        marrentill_witness.observe_script_lifecycle(bank_trip_stop.clone());
        assert!(marrentill_witness.qualify().is_err());

        let mut wrong_reason = bank_trip_stop.clone();
        wrong_reason.reason = "harness stop".into();
        let mut wrong_stop = witness(case, &baseline, [&cleaned, &exhausted]);
        wrong_stop.observe_script_lifecycle(wrong_reason);
        assert!(wrong_stop.qualify().is_err());

        let mut stop_before_exhaustion = witness(case, &baseline, [&cleaned]);
        stop_before_exhaustion.observe_script_lifecycle(bank_trip_stop);
        stop_before_exhaustion.observe(&exhausted);
        assert!(
            stop_before_exhaustion.qualify().is_err(),
            "a lifecycle receipt observed before the fresh empty bank cannot qualify later"
        );

        assert!(witness(case, &baseline, [&cleaned, &exhausted])
            .qualify()
            .is_err());
    }

    #[test]
    fn gem_cutter_requires_chisel_preservation_and_no_crush() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(gem_cutter_requires_chisel_preservation_and_no_crush_checks)
            .expect("spawn the gem cutter checks")
            .join()
            .expect("gem cutter checks");
    }

    fn gem_cutter_requires_chisel_preservation_and_no_crush_checks() {
        for (case, named) in [
            (CoreCase::GemCutter, false),
            (CoreCase::GemCutterNamed, true),
        ] {
            let mut baseline = gem_obs(
                &[],
                &[
                    (r289_item_id("chisel"), 1),
                    (r289_item_id("uncut_sapphire"), 28),
                ],
                20_000,
            );
            if named {
                baseline.bank_ids.insert(r289_item_id("uncut_opal"), 4);
            }
            validate_case_baseline(case, &baseline).unwrap();

            let first = gem_obs(
                &[(r289_item_id("chisel"), 1), (r289_item_id("sapphire"), 27)],
                &[],
                33_500,
            );
            let mut deposited = gem_obs(
                &[(r289_item_id("chisel"), 1)],
                &[
                    (r289_item_id("sapphire"), 27),
                    (r289_item_id("uncut_sapphire"), 1),
                    (r289_item_id("uncut_opal"), if named { 4 } else { 0 }),
                ],
                33_500,
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut withdrawn = gem_obs(
                &[
                    (r289_item_id("chisel"), 1),
                    (r289_item_id("uncut_sapphire"), 1),
                ],
                &[
                    (r289_item_id("sapphire"), 27),
                    (r289_item_id("uncut_opal"), if named { 4 } else { 0 }),
                ],
                33_500,
            );
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            let cut = gem_obs(
                &[(r289_item_id("chisel"), 1), (r289_item_id("sapphire"), 1)],
                &[],
                34_000,
            );

            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &cut])
                    .qualify()
                    .is_ok()
            );
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&first]).qualify().is_err());
            assert!(witness(case, &baseline, [&first, &deposited, &withdrawn])
                .qualify()
                .is_err());

            let mut name_only = first.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Sapphire".into(), 27);
            name_only.items.insert("Chisel".into(), 1);
            assert!(
                witness(case, &baseline, [&name_only, &deposited, &withdrawn, &cut])
                    .qualify()
                    .is_err()
            );

            let crushed = gem_obs(
                &[
                    (r289_item_id("chisel"), 1),
                    (r289_item_id("sapphire"), 27),
                    (r289_item_id("crushed_gemstone"), 1),
                ],
                &[],
                33_500,
            );
            assert!(
                witness(case, &baseline, [&crushed, &deposited, &withdrawn, &cut])
                    .qualify()
                    .is_err()
            );

            let mut no_chisel = first.clone();
            no_chisel.item_ids.remove(&r289_item_id("chisel"));
            assert!(
                witness(case, &baseline, [&no_chisel, &deposited, &withdrawn, &cut])
                    .qualify()
                    .is_err()
            );

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(witness(case, &baseline, [&first, &stale, &withdrawn, &cut])
                .qualify()
                .is_err());
            withdrawn.bank_generation = 2;
            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &cut])
                    .qualify()
                    .is_err()
            );
            withdrawn.bank_generation = 1;

            if named {
                let mut took_opal = withdrawn.clone();
                took_opal.item_ids.insert(r289_item_id("uncut_opal"), 4);
                took_opal.bank_ids.insert(r289_item_id("uncut_opal"), 0);
                assert!(
                    witness(case, &baseline, [&first, &deposited, &took_opal, &cut])
                        .qualify()
                        .is_err()
                );
            }

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(r289_item_id("sapphire"), 27);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    fn bounded_loc(id: i32, tile: (i32, i32, i32), name: &str, open: bool) -> BoundedLoc {
        BoundedLoc {
            id,
            x: tile.0,
            z: tile.1,
            level: tile.2,
            name: Some(name.into()),
            open,
        }
    }

    fn door_obs(tile: (i32, i32, i32), locs: Vec<BoundedLoc>) -> Observation {
        let mut observation = observation(&[], &[], &[]);
        observation.tile = Some(tile);
        observation.loc_facts = locs;
        observation
    }

    fn gnome_obs(tile: (i32, i32, i32), agility_xp: i32) -> Observation {
        let mut observation = observation(&[], &[("agility", agility_xp)], &[]);
        observation.tile = Some(tile);
        observation
    }

    #[test]
    fn wildy_agility_is_a_registered_catalog_core_case() {
        assert_eq!(
            CoreCase::parse("wildy_agility").unwrap().card_name(),
            "WildyAgility"
        );
    }

    #[test]
    fn brimhaven_agility_is_a_registered_catalog_core_case() {
        assert_eq!(
            CoreCase::parse("brimhaven_agility").unwrap().card_name(),
            "BrimhavenAgility"
        );
    }

    fn wildy_obs(tile: (i32, i32, i32), agility_xp: i32) -> Observation {
        let mut observation = observation(&[], &[("agility", agility_xp)], &[]);
        observation.tile = Some(tile);
        observation
    }

    #[test]
    fn wildy_agility_requires_the_ordered_lap_bonus_and_second_pipe() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut baseline = wildy_obs(WILDY_START, 1_000);
        baseline.levels.insert("agility".into(), 52);
        baseline.item_ids.insert(r289_item_id("lobster"), 5);
        validate_case_baseline(CoreCase::WildyAgility, &baseline).unwrap();
        let mut under_level = baseline.clone();
        under_level.levels.insert("agility".into(), 51);
        assert!(validate_case_baseline(CoreCase::WildyAgility, &under_level).is_err());
        let mut under_food = baseline.clone();
        under_food.item_ids.insert(r289_item_id("lobster"), 4);
        assert!(validate_case_baseline(CoreCase::WildyAgility, &under_food).is_err());
        let mut low_base_hp = baseline.clone();
        low_base_hp.levels.insert("hitpoints".into(), 39);
        assert!(validate_case_baseline(CoreCase::WildyAgility, &low_base_hp).is_err());
        let mut low_effective_hp = baseline.clone();
        low_effective_hp
            .effective_levels
            .insert("hitpoints".into(), 39);
        assert!(validate_case_baseline(CoreCase::WildyAgility, &low_effective_hp).is_err());

        let ridge = wildy_obs((2998, 3933, 0), 1_015);
        let pipe = wildy_obs((3004, 3947, 0), 1_027);
        let rope = wildy_obs((3005, 3958, 0), 1_047);
        let stone = wildy_obs((2996, 3960, 0), 1_067);
        let log = wildy_obs((2994, 3945, 0), 1_087);
        let raw_scenery_plane_log = wildy_obs((2994, 3945, 1), 1_087);
        let rocks = wildy_obs((2994, 3933, 0), 1_586);
        let second_pipe = wildy_obs((3004, 3947, 0), 1_598);

        assert!(witness(
            CoreCase::WildyAgility,
            &baseline,
            [&ridge, &pipe, &rope, &stone, &log, &rocks, &second_pipe]
        )
        .qualify()
        .is_ok());
        assert!(witness(
            CoreCase::WildyAgility,
            &baseline,
            [
                &ridge,
                &pipe,
                &rope,
                &stone,
                &raw_scenery_plane_log,
                &rocks,
                &second_pipe,
            ]
        )
        .qualify()
        .is_err());
        assert!(witness(CoreCase::WildyAgility, &baseline, [&ridge])
            .qualify()
            .is_err());
        assert!(witness(
            CoreCase::WildyAgility,
            &baseline,
            [&ridge, &pipe, &rope, &stone, &log, &rocks]
        )
        .qualify()
        .is_err());

        let only_571 = wildy_obs((3004, 3947, 0), 1_571);
        assert!(witness(
            CoreCase::WildyAgility,
            &baseline,
            [&ridge, &pipe, &rope, &stone, &log, &rocks, &only_571]
        )
        .qualify()
        .is_err());

        let queued = wildy_obs((3004, 3947, 0), 1_598);
        assert!(witness(CoreCase::WildyAgility, &baseline, [&queued])
            .qualify()
            .is_err());

        let high_z_pit = wildy_obs((2998, 9933, 0), 1_015);
        assert!(witness(
            CoreCase::WildyAgility,
            &baseline,
            [
                &high_z_pit,
                &pipe,
                &rope,
                &stone,
                &log,
                &rocks,
                &second_pipe,
            ]
        )
        .qualify()
        .is_err());

        let wrong_side = wildy_obs((3004, 3937, 0), 1_027);
        assert!(witness(
            CoreCase::WildyAgility,
            &baseline,
            [
                &ridge,
                &wrong_side,
                &rope,
                &stone,
                &log,
                &rocks,
                &second_pipe
            ]
        )
        .qualify()
        .is_err());

        let mut wolf_pit = wildy_obs((2998, 3933, 0), 1_015);
        wolf_pit.chat = vec![(
            1,
            "You lose your footing and fall into the wolf pit.".into(),
        )];
        assert!(witness(CoreCase::WildyAgility, &baseline, [&wolf_pit])
            .qualify()
            .is_err());
    }

    fn brimhaven_obs(
        tile: (i32, i32, i32),
        agility_xp: i32,
        coins: i32,
        tickets: i32,
        varp: i32,
        chat: &[(i32, &str)],
    ) -> Observation {
        let mut observation = observation(&[], &[("agility", agility_xp)], chat);
        observation.tile = Some(tile);
        observation.item_ids = [
            (r289_item_id("coins"), coins),
            (r289_item_id("lobster"), 10),
            (r289_item_id("agilityarena_ticket"), tickets),
        ]
        .into_iter()
        .collect();
        observation.levels.insert("agility".into(), 52);
        observation.effective_levels.insert("agility".into(), 52);
        observation.varps.insert(BRIMHAVEN_ARENA_VARP, varp);
        observation
    }

    #[test]
    fn brimhaven_agility_requires_fee_movement_tag_ticket_and_subsequent_work() {
        if !api::test_support::game_data_available() {
            return;
        }
        let baseline = brimhaven_obs(
            BRIMHAVEN_START,
            1_000,
            1_000,
            0,
            0,
            &[(4, "Tag the next pillar")],
        );
        validate_case_baseline(CoreCase::BrimhavenAgility, &baseline).unwrap();
        let mut pre_paid = baseline.clone();
        pre_paid.varps.insert(BRIMHAVEN_ARENA_VARP, 2);
        assert!(validate_case_baseline(CoreCase::BrimhavenAgility, &pre_paid).is_err());
        let mut seeded_ticket = baseline.clone();
        seeded_ticket
            .item_ids
            .insert(r289_item_id("agilityarena_ticket"), 1);
        assert!(validate_case_baseline(CoreCase::BrimhavenAgility, &seeded_ticket).is_err());
        let mut underfunded = baseline.clone();
        underfunded.item_ids.insert(r289_item_id("coins"), 199);
        assert!(validate_case_baseline(CoreCase::BrimhavenAgility, &underfunded).is_err());
        let mut underqualified = baseline.clone();
        underqualified.levels.insert("agility".into(), 51);
        let error = validate_case_baseline(CoreCase::BrimhavenAgility, &underqualified)
            .expect_err("Agility 51 must not qualify Brimhaven");
        assert!(
            error.contains("surface entrance (2809,3194,0), Agility 52"),
            "{error}"
        );
        let mut drained = baseline.clone();
        drained.effective_levels.insert("agility".into(), 51);
        assert!(validate_case_baseline(CoreCase::BrimhavenAgility, &drained).is_err());

        let paid = brimhaven_obs(BRIMHAVEN_START, 1_000, 800, 0, 2, &[]);
        let entered = brimhaven_obs((2805, 9590, 3), 1_000, 800, 0, 2, &[]);
        let moved = brimhaven_obs((2805, 9579, 3), 1_006, 800, 0, 2, &[]);
        let first_tag = brimhaven_obs(
            (2805, 9579, 3),
            1_006,
            800,
            0,
            15,
            &[(5, "Tag the next pillar")],
        );
        let ticket = brimhaven_obs((2794, 9579, 3), 1_012, 800, 1, 7, &[]);
        let subsequent = brimhaven_obs((2783, 9579, 3), 1_018, 800, 1, 6, &[]);

        assert!(witness(
            CoreCase::BrimhavenAgility,
            &baseline,
            [&paid, &entered, &moved, &first_tag, &ticket, &subsequent]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::BrimhavenAgility, &baseline, [&paid])
            .qualify()
            .is_err());
        assert!(
            witness(CoreCase::BrimhavenAgility, &baseline, [&paid, &entered])
                .qualify()
                .is_err()
        );
        assert!(witness(
            CoreCase::BrimhavenAgility,
            &baseline,
            [&paid, &entered, &moved, &first_tag]
        )
        .qualify()
        .is_err());
        assert!(witness(
            CoreCase::BrimhavenAgility,
            &baseline,
            [&paid, &entered, &moved, &first_tag, &ticket]
        )
        .qualify()
        .is_err());

        let stale_tag = brimhaven_obs(
            (2805, 9579, 3),
            1_006,
            800,
            0,
            15,
            &[(4, "Tag the next pillar")],
        );
        assert!(witness(
            CoreCase::BrimhavenAgility,
            &baseline,
            [&paid, &entered, &moved, &stale_tag, &ticket, &subsequent]
        )
        .qualify()
        .is_err());

        let wrong_hint = brimhaven_obs(
            (2805, 9579, 3),
            1_006,
            800,
            0,
            15,
            &[(
                5,
                "You can only get a ticket when the flashing arrow is above the pillar.",
            )],
        );
        assert!(witness(
            CoreCase::BrimhavenAgility,
            &baseline,
            [&paid, &entered, &moved, &wrong_hint, &ticket, &subsequent]
        )
        .qualify()
        .is_err());
    }

    fn flax_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
    ) -> Observation {
        let mut observation = observation(&[], &[], &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn door_opener_requires_selected_world_change_not_queued_open() {
        for (case, stand, packed, closed, open, name) in [
            (
                CoreCase::DoorOpener,
                LUMBRIDGE_DOOR_STAND,
                LUMBRIDGE_DOOR,
                WOODEN_DOOR_CLOSED_ID,
                WOODEN_DOOR_OPEN_ID,
                "Door",
            ),
            (
                CoreCase::DoorOpenerGate,
                LUMBRIDGE_GATE_STAND,
                LUMBRIDGE_GATE,
                WOODEN_GATE_CLOSED_ID,
                WOODEN_GATE_OPEN_ID,
                "Gate",
            ),
        ] {
            let shut = bounded_loc(closed, packed, name, true);
            let baseline = door_obs(stand, vec![shut.clone()]);
            validate_case_baseline(case, &baseline).unwrap();

            let opened = door_obs(stand, vec![bounded_loc(open, packed, name, false)]);
            assert!(witness(case, &baseline, [&opened]).qualify().is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());

            let queued = door_obs(stand, vec![shut.clone()]);
            assert!(witness(case, &baseline, [&queued]).qualify().is_err());

            let unrelated = door_obs(
                stand,
                vec![
                    shut.clone(),
                    bounded_loc(open, (3100, 3100, 0), name, false),
                ],
            );
            assert!(witness(case, &baseline, [&unrelated]).qualify().is_err());

            let mut already_open = baseline.clone();
            already_open.loc_facts = vec![bounded_loc(open, packed, name, false)];
            assert!(validate_case_baseline(case, &already_open).is_err());
        }
    }

    #[test]
    fn gnome_course_requires_complete_lap_and_second_lap_progress() {
        for (case, start) in [
            (CoreCase::GnomeCourse, GNOME_START),
            (CoreCase::GnomeCourseRadius, GNOME_RADIUS_START),
        ] {
            let baseline = gnome_obs(start, 0);
            validate_case_baseline(case, &baseline).unwrap();

            let log = gnome_obs(GNOME_AFTER_LOG, 7);
            let ground = gnome_obs(GNOME_GROUND_RETURN, 27);
            let pipe = gnome_obs(GNOME_PIPE, 32);
            let first_lap_return = gnome_obs((2482, 3437, 0), 86);
            let queued_next_log = gnome_obs(GNOME_AFTER_LOG, 86);
            let second = gnome_obs(GNOME_AFTER_LOG, 94);
            assert!(witness(case, &baseline, [&log, &ground, &pipe, &second])
                .qualify()
                .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&log]).qualify().is_err());
            assert!(witness(case, &baseline, [&log, &log]).qualify().is_err());
            assert!(witness(case, &baseline, [&log, &ground, &pipe])
                .qualify()
                .is_err());
            for incomplete in [&first_lap_return, &queued_next_log] {
                assert!(witness(case, &baseline, [&log, &ground, &pipe, incomplete])
                    .qualify()
                    .is_err());
            }
        }
    }

    /// The radius cell's Start baseline is the scenario's own off-course
    /// tele, exactly, and the course start is no longer a radius baseline.
    #[test]
    fn gnome_course_radius_baseline_is_the_scenario_witness_tile() {
        let radius = scenario::get("gnome_course_radius").expect("gnome_course_radius");
        let start = radius
            .steps
            .iter()
            .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
            .expect("StartScript");
        let (x, z, level) = GNOME_RADIUS_START;
        assert_eq!(
            radius.steps[start - 1].wait.arm,
            scenario::Proof::Arrived { x, z, level }
        );
        let at_course_start = gnome_obs(GNOME_START, 0);
        assert!(validate_case_baseline(CoreCase::GnomeCourseRadius, &at_course_start).is_err());
        assert!(
            validate_case_baseline(CoreCase::GnomeCourse, &gnome_obs(GNOME_RADIUS_START, 0))
                .is_err()
        );
    }

    #[test]
    fn flax_picker_requires_full_pack_deposit_return_and_further_pick() {
        if !api::test_support::game_data_available() {
            return;
        }
        let baseline = flax_obs(FLAX_FIELD, &[], &[]);
        validate_case_baseline(CoreCase::FlaxPicker, &baseline).unwrap();

        let first = flax_obs(FLAX_FIELD, &[(r289_item_id("flax"), 28)], &[]);
        let mut deposited = flax_obs(FLAX_FIELD, &[], &[(r289_item_id("flax"), 28)]);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut returned = flax_obs(FLAX_FIELD, &[], &[]);
        returned.bank_generation = 2;
        let mut further = flax_obs(FLAX_FIELD, &[(r289_item_id("flax"), 1)], &[]);
        further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxPicker,
            &baseline,
            [&first, &deposited, &returned, &further]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::FlaxPicker, &baseline, [&baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::FlaxPicker, &baseline, [&first])
            .qualify()
            .is_err());
        assert!(
            witness(CoreCase::FlaxPicker, &baseline, [&first, &deposited])
                .qualify()
                .is_err()
        );

        // A fabricated closed snapshot without a new modal generation is stale.
        let mut unclosed_return = returned.clone();
        unclosed_return.bank_generation = deposited.bank_generation;
        let mut unclosed_further = further.clone();
        unclosed_further.bank_generation = deposited.bank_generation;
        assert!(witness(
            CoreCase::FlaxPicker,
            &baseline,
            [&first, &deposited, &unclosed_return, &unclosed_further]
        )
        .qualify()
        .is_err());

        let mut stale = deposited;
        stale.bank_loaded = false;
        assert!(witness(
            CoreCase::FlaxPicker,
            &baseline,
            [&first, &stale, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut seeded = baseline;
        seeded.item_ids.insert(r289_item_id("flax"), 28);
        assert!(validate_case_baseline(CoreCase::FlaxPicker, &seeded).is_err());
    }

    fn superheater_obs(
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        equipment_ids: &[(i32, i32)],
        magic_xp: i32,
        smithing_xp: i32,
        smithing_level: i32,
    ) -> Observation {
        let mut observation =
            observation(&[], &[("magic", magic_xp), ("smithing", smithing_xp)], &[]);
        observation.tile = Some((3185, 3440, 0));
        observation.levels.insert("magic".into(), 43);
        observation.levels.insert("smithing".into(), smithing_level);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.equipment_ids = equipment_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn superheater_requires_exact_ids_staff_and_bank_cycle() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(superheater_requires_exact_ids_staff_and_bank_cycle_checks)
            .expect("spawn the superheater checks")
            .join()
            .expect("superheater checks");
    }

    fn superheater_requires_exact_ids_staff_and_bank_cycle_checks() {
        for (case, bar, primary, secondary, staff, steel, smithing) in [
            (
                CoreCase::Superheater,
                r289_item_id("bronze_bar"),
                r289_item_id("copper_ore"),
                r289_item_id("tin_ore"),
                r289_item_id("staff_of_fire"),
                false,
                1,
            ),
            (
                CoreCase::SuperheaterSteel,
                r289_item_id("steel_bar"),
                r289_item_id("iron_ore"),
                r289_item_id("coal"),
                r289_item_id("staff_of_fire"),
                true,
                30,
            ),
            (
                CoreCase::SuperheaterFireBattlestaff,
                r289_item_id("bronze_bar"),
                r289_item_id("copper_ore"),
                r289_item_id("tin_ore"),
                r289_item_id("fire_battlestaff"),
                false,
                1,
            ),
        ] {
            let mut baseline = superheater_obs(&[], &[], &[], 10_000, 1_000, smithing);
            if case == CoreCase::SuperheaterFireBattlestaff {
                assert!(validate_case_baseline(case, &baseline).is_err());
                baseline.levels.insert("attack".into(), 30);
            }
            validate_case_baseline(case, &baseline).unwrap();

            let primary_n = 9;
            let secondary_n = if steel { 18 } else { 9 };
            let first = superheater_obs(
                &[(bar, 9), (r289_item_id("naturerune"), 41)],
                &[],
                &[(staff, 1)],
                10_053,
                1_056,
                smithing,
            );
            let mut deposited = superheater_obs(
                &[(r289_item_id("naturerune"), 41)],
                &[
                    (bar, 9),
                    (primary, 91),
                    (secondary, if steel { 182 } else { 91 }),
                ],
                &[(staff, 1)],
                10_053,
                1_056,
                smithing,
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut withdrawn = superheater_obs(
                &[
                    (primary, primary_n),
                    (secondary, secondary_n),
                    (r289_item_id("naturerune"), 41),
                ],
                &[
                    (bar, 9),
                    (primary, 91 - primary_n),
                    (secondary, if steel { 182 - 18 } else { 91 - 9 }),
                ],
                &[(staff, 1)],
                10_053,
                1_056,
                smithing,
            );
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            let further = superheater_obs(
                &[
                    (bar, 1),
                    (primary, primary_n - 1),
                    (secondary, secondary_n - if steel { 2 } else { 1 }),
                    (r289_item_id("naturerune"), 40),
                ],
                &[],
                &[(staff, 1)],
                10_106,
                1_062,
                smithing,
            );

            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &further])
                    .qualify()
                    .is_ok()
            );
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&first]).qualify().is_err());
            assert!(witness(case, &baseline, [&first, &deposited, &withdrawn])
                .qualify()
                .is_err());

            let xp_only = superheater_obs(
                &[(r289_item_id("naturerune"), 50)],
                &[],
                &[(staff, 1)],
                10_053,
                1_056,
                smithing,
            );
            assert!(witness(
                case,
                &baseline,
                [&xp_only, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_err());

            let mut name_only = first.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Bronze bar".into(), 9);
            name_only.items.insert("Nature rune".into(), 41);
            assert!(witness(
                case,
                &baseline,
                [&name_only, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(
                witness(case, &baseline, [&first, &stale, &withdrawn, &further])
                    .qualify()
                    .is_err()
            );
            let mut closed_deposit = deposited.clone();
            closed_deposit.bank_open = false;
            assert!(witness(
                case,
                &baseline,
                [&first, &closed_deposit, &withdrawn, &further]
            )
            .qualify()
            .is_err());
            withdrawn.bank_generation = 2;
            assert!(
                witness(case, &baseline, [&first, &deposited, &withdrawn, &further])
                    .qualify()
                    .is_err()
            );
            withdrawn.bank_generation = 1;

            let mut no_staff = first.clone();
            no_staff.equipment_ids.clear();
            assert!(witness(
                case,
                &baseline,
                [&no_staff, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_err());

            if steel {
                let mut one_coal = withdrawn.clone();
                one_coal.item_ids.insert(r289_item_id("coal"), 9);
                assert!(
                    witness(case, &baseline, [&first, &deposited, &one_coal, &further])
                        .qualify()
                        .is_err()
                );
                let mut iron_bar = first.clone();
                iron_bar.item_ids.insert(r289_item_id("iron_bar"), 1);
                assert!(witness(
                    case,
                    &baseline,
                    [&iron_bar, &deposited, &withdrawn, &further]
                )
                .qualify()
                .is_err());
            } else {
                let mut steel_bar = first.clone();
                steel_bar.item_ids.insert(r289_item_id("steel_bar"), 1);
                assert!(witness(
                    case,
                    &baseline,
                    [&steel_bar, &deposited, &withdrawn, &further]
                )
                .qualify()
                .is_err());
            }

            if case == CoreCase::SuperheaterFireBattlestaff {
                let mut default_staff = first.clone();
                default_staff.equipment_ids.clear();
                default_staff
                    .equipment_ids
                    .insert(r289_item_id("staff_of_fire"), 1);
                assert!(witness(
                    case,
                    &baseline,
                    [&default_staff, &deposited, &withdrawn, &further]
                )
                .qualify()
                .is_err());
            }

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(bar, 1);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    fn vial_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
    ) -> Observation {
        let mut observation = observation(&[], &[], &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn vial_filler_requires_fountain_fill_deposit_restock_and_further_fill() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (case, bank) in [
            (CoreCase::VialFiller, FALADOR_WEST_BANK),
            (CoreCase::VialFillerEast, FALADOR_EAST_BANK),
        ] {
            let baseline = vial_obs(bank, &[], &[]);
            validate_case_baseline(case, &baseline).unwrap();

            let filled = vial_obs(FALADOR_FOUNTAIN, &[(r289_item_id("vial_water"), 28)], &[]);
            let mut deposited = vial_obs(
                bank,
                &[],
                &[
                    (r289_item_id("vial_water"), 28),
                    (r289_item_id("vial_empty"), 28),
                ],
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut withdrawn = vial_obs(
                bank,
                &[(r289_item_id("vial_empty"), 28)],
                &[(r289_item_id("vial_water"), 28)],
            );
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            let mut returned = vial_obs(FALADOR_FOUNTAIN, &[(r289_item_id("vial_empty"), 28)], &[]);
            returned.bank_generation = 2;
            let mut further = vial_obs(FALADOR_FOUNTAIN, &[(r289_item_id("vial_water"), 1)], &[]);
            further.bank_generation = 2;

            assert!(witness(
                case,
                &baseline,
                [&filled, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&filled]).qualify().is_err());
            assert!(witness(
                case,
                &baseline,
                [&filled, &deposited, &withdrawn, &returned]
            )
            .qualify()
            .is_err());

            // A fabricated closed snapshot without a new modal generation is stale.
            let mut unclosed_return = returned.clone();
            unclosed_return.bank_generation = deposited.bank_generation;
            let mut unclosed_further = further.clone();
            unclosed_further.bank_generation = deposited.bank_generation;
            assert!(witness(
                case,
                &baseline,
                [
                    &filled,
                    &deposited,
                    &withdrawn,
                    &unclosed_return,
                    &unclosed_further
                ]
            )
            .qualify()
            .is_err());

            let mut name_only = filled.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Vial of water".into(), 28);
            assert!(witness(
                case,
                &baseline,
                [&name_only, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(witness(
                case,
                &baseline,
                [&filled, &stale, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut not_fountain = filled.clone();
            not_fountain.tile = Some(bank);
            assert!(witness(
                case,
                &baseline,
                [&not_fountain, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(r289_item_id("vial_water"), 1);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    fn potion_obs(
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        herblore_xp: i32,
        herblore_level: i32,
    ) -> Observation {
        let mut observation = observation(&[], &[("herblore", herblore_xp)], &[]);
        observation.tile = Some((3185, 3440, 0));
        observation.levels.insert("herblore".into(), herblore_level);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation
    }

    #[test]
    fn potion_maker_requires_staged_unf_finished_deposit_and_further_product() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(potion_maker_requires_staged_unf_finished_deposit_and_further_product_checks)
            .expect("spawn the potion maker checks")
            .join()
            .expect("potion maker checks");
    }

    fn potion_maker_requires_staged_unf_finished_deposit_and_further_product_checks() {
        for (case, herb, unf, secondary, finished, wrong_unf, wrong_finished, named, level) in [
            (
                CoreCase::PotionMaker,
                r289_item_id("guam_leaf"),
                r289_item_id("guamvial"),
                r289_item_id("eye_of_newt"),
                r289_item_id("3dose1attack"),
                r289_item_id("ranarrvial"),
                r289_item_id("3doseprayerrestore"),
                false,
                3,
            ),
            (
                CoreCase::PotionMakerNamed,
                r289_item_id("ranarr_weed"),
                r289_item_id("ranarrvial"),
                r289_item_id("snape_grass"),
                r289_item_id("3doseprayerrestore"),
                r289_item_id("guamvial"),
                r289_item_id("3dose1attack"),
                true,
                38,
            ),
        ] {
            let mut baseline = potion_obs(&[], &[], 1_000, level);
            if named {
                baseline.bank_ids.insert(r289_item_id("guam_leaf"), 14);
            }
            validate_case_baseline(case, &baseline).unwrap();

            let unfinished = potion_obs(&[(unf, 14)], &[], 1_000, level);
            let made = potion_obs(&[(finished, 14)], &[], 1_025, level);
            let mut deposited_bank = vec![
                (finished, 14),
                (herb, 28),
                (r289_item_id("vial_water"), 28),
                (secondary, 28),
            ];
            if named {
                deposited_bank.push((r289_item_id("guam_leaf"), 14));
            }
            let mut deposited = potion_obs(&[], &deposited_bank, 1_025, level);
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut withdrawn_bank = vec![
                (finished, 14),
                (herb, 14),
                (r289_item_id("vial_water"), 14),
                (secondary, 28),
            ];
            if named {
                withdrawn_bank.push((r289_item_id("guam_leaf"), 14));
            }
            let mut withdrawn = potion_obs(
                &[(herb, 14), (r289_item_id("vial_water"), 14)],
                &withdrawn_bank,
                1_025,
                level,
            );
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            let further = potion_obs(
                &[(unf, 14), (r289_item_id("vial_water"), 0)],
                &[],
                1_025,
                level,
            );

            assert!(witness(
                case,
                &baseline,
                [&unfinished, &made, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&unfinished]).qualify().is_err());
            assert!(witness(case, &baseline, [&unfinished, &made])
                .qualify()
                .is_err());
            assert!(witness(
                case,
                &baseline,
                [&unfinished, &made, &deposited, &withdrawn]
            )
            .qualify()
            .is_err());

            let mut name_only = unfinished.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Unfinished potion".into(), 14);
            assert!(witness(
                case,
                &baseline,
                [&name_only, &made, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(witness(
                case,
                &baseline,
                [&unfinished, &made, &stale, &withdrawn, &further]
            )
            .qualify()
            .is_err());

            let mut wrong = made.clone();
            wrong.item_ids.insert(wrong_finished, 1);
            assert!(witness(
                case,
                &baseline,
                [&unfinished, &wrong, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_err());
            let mut wrong_unfinished = unfinished.clone();
            wrong_unfinished.item_ids.insert(wrong_unf, 1);
            assert!(witness(
                case,
                &baseline,
                [&wrong_unfinished, &made, &deposited, &withdrawn, &further]
            )
            .qualify()
            .is_err());

            if named {
                let mut took_guam = withdrawn.clone();
                took_guam.item_ids.insert(r289_item_id("guam_leaf"), 14);
                took_guam.bank_ids.insert(r289_item_id("guam_leaf"), 0);
                assert!(witness(
                    case,
                    &baseline,
                    [&unfinished, &made, &deposited, &took_guam, &further]
                )
                .qualify()
                .is_err());
            }

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(finished, 1);
            assert!(validate_case_baseline(case, &seeded).is_err());
            let mut seeded_unf = baseline.clone();
            seeded_unf.item_ids.insert(unf, 1);
            assert!(validate_case_baseline(case, &seeded_unf).is_err());
        }
    }

    fn tanner_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        main_modal: i32,
        widgets: &[i32],
    ) -> Observation {
        let mut observation = observation(&[], &[], &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.main_modal = main_modal;
        observation.widget_ids = widgets.iter().copied().collect();
        observation
    }

    #[test]
    fn tanner_bot_requires_widget_conversion_deposit_restock_and_further_tan() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(tanner_bot_requires_widget_conversion_deposit_restock_and_further_tan_checks)
            .expect("spawn the tanner checks")
            .join()
            .expect("tanner checks");
    }

    fn tanner_bot_requires_widget_conversion_deposit_restock_and_further_tan_checks() {
        for (case, product, wrong, tan_all) in [
            (
                CoreCase::TannerBot,
                r289_item_id("leather"),
                r289_item_id("hard_leather"),
                SOFT_TAN_ALL_COM,
            ),
            (
                CoreCase::TannerBotHard,
                r289_item_id("hard_leather"),
                r289_item_id("leather"),
                HARD_TAN_ALL_COM,
            ),
        ] {
            let baseline = tanner_obs(AL_KHARID_BANK, &[], &[], -1, &[]);
            validate_case_baseline(case, &baseline).unwrap();

            let widget = tanner_obs(
                TANNER_STAND,
                &[
                    (r289_item_id("cow_hide"), 27),
                    (r289_item_id("coins"), 2000),
                ],
                &[],
                TANNER_IF,
                &[tan_all],
            );
            let tanned = tanner_obs(
                TANNER_STAND,
                &[(product, 27), (r289_item_id("coins"), 1973)],
                &[],
                TANNER_IF,
                &[tan_all],
            );
            let mut deposited = tanner_obs(
                AL_KHARID_BANK,
                &[(r289_item_id("coins"), 1973)],
                &[
                    (product, 27),
                    (r289_item_id("cow_hide"), 1),
                    (r289_item_id("coins"), 3000),
                ],
                -1,
                &[],
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut withdrawn = tanner_obs(
                AL_KHARID_BANK,
                &[(r289_item_id("cow_hide"), 1), (r289_item_id("coins"), 1973)],
                &[(product, 27), (r289_item_id("coins"), 3000)],
                -1,
                &[],
            );
            withdrawn.bank_open = true;
            withdrawn.bank_loaded = true;
            withdrawn.bank_generation = 1;
            let mut returned = tanner_obs(
                TANNER_STAND,
                &[(r289_item_id("cow_hide"), 1), (r289_item_id("coins"), 1973)],
                &[],
                -1,
                &[],
            );
            returned.bank_generation = 2;
            let mut further = tanner_obs(
                TANNER_STAND,
                &[(product, 1), (r289_item_id("coins"), 1972)],
                &[],
                -1,
                &[],
            );
            further.bank_generation = 2;

            assert!(witness(
                case,
                &baseline,
                [&widget, &tanned, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&widget]).qualify().is_err());
            assert!(witness(case, &baseline, [&widget, &tanned])
                .qualify()
                .is_err());
            assert!(witness(
                case,
                &baseline,
                [&widget, &tanned, &deposited, &withdrawn, &returned]
            )
            .qualify()
            .is_err());

            let mut unclosed_return = returned.clone();
            unclosed_return.bank_generation = deposited.bank_generation;
            let mut unclosed_further = further.clone();
            unclosed_further.bank_generation = deposited.bank_generation;
            assert!(witness(
                case,
                &baseline,
                [
                    &widget,
                    &tanned,
                    &deposited,
                    &withdrawn,
                    &unclosed_return,
                    &unclosed_further
                ]
            )
            .qualify()
            .is_err());

            let mut name_only = tanned.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Leather".into(), 27);
            assert!(witness(
                case,
                &baseline,
                [&widget, &name_only, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(witness(
                case,
                &baseline,
                [&widget, &tanned, &stale, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut coins_only = tanned.clone();
            coins_only.item_ids.remove(&product);
            assert!(witness(
                case,
                &baseline,
                [
                    &widget,
                    &coins_only,
                    &deposited,
                    &withdrawn,
                    &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let queued = widget.clone();
            assert!(witness(
                case,
                &baseline,
                [&queued, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut shop = widget.clone();
            shop.tile = Some(DOMMIK_STAND);
            shop.main_modal = SHOPMAIN;
            shop.widget_ids.clear();
            let mut shop_tanned = tanned.clone();
            shop_tanned.tile = Some(DOMMIK_STAND);
            shop_tanned.main_modal = SHOPMAIN;
            assert!(witness(
                case,
                &baseline,
                [
                    &shop,
                    &shop_tanned,
                    &deposited,
                    &withdrawn,
                    &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let mut wrong_obs = tanned.clone();
            wrong_obs.item_ids.insert(wrong, 1);
            assert!(witness(
                case,
                &baseline,
                [&widget, &wrong_obs, &deposited, &withdrawn, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(product, 1);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    fn runecraft_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        xp: i32,
        rc_level: i32,
    ) -> Observation {
        let mut observation = observation(&[], &[("runecraft", xp)], &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.levels.insert("runecraft".into(), rc_level);
        observation
    }

    #[test]
    fn rune_crafter_requires_temple_conversion_portal_deposit_restock_and_further_craft() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(rune_crafter_requires_temple_conversion_portal_deposit_restock_and_further_craft_checks)
            .expect("spawn the rune crafter checks")
            .join()
            .expect("rune crafter checks");
    }

    fn rune_crafter_requires_temple_conversion_portal_deposit_restock_and_further_craft_checks() {
        for (case, bank, ruins, altar, rune, wrong, talisman, rc_level) in [
            (
                CoreCase::RuneCrafter,
                FALADOR_EAST_BANK,
                RUNECRAFTER_AIR_RUINS,
                AIR_ALTAR,
                r289_item_id("airrune"),
                r289_item_id("earthrune"),
                r289_item_id("air_talisman"),
                1,
            ),
            (
                CoreCase::RuneCrafterEarth,
                VARROCK_EAST_BANK,
                RUNECRAFTER_EARTH_RUINS,
                EARTH_ALTAR,
                r289_item_id("earthrune"),
                r289_item_id("airrune"),
                r289_item_id("earth_talisman"),
                9,
            ),
            (
                CoreCase::MuleCrafter,
                FALADOR_EAST_BANK,
                MULECRAFTER_AIR_RUINS,
                AIR_ALTAR,
                r289_item_id("airrune"),
                r289_item_id("earthrune"),
                r289_item_id("air_talisman"),
                1,
            ),
        ] {
            let baseline = runecraft_obs(bank, &[], &[], 0, rc_level);
            validate_case_baseline(case, &baseline).unwrap();

            let withdrawn = runecraft_obs(
                bank,
                &[(r289_item_id("blankrune"), 27), (talisman, 1)],
                &[],
                0,
                rc_level,
            );
            let entered = runecraft_obs(
                altar,
                &[(r289_item_id("blankrune"), 27), (talisman, 1)],
                &[],
                0,
                rc_level,
            );
            let crafted = runecraft_obs(altar, &[(rune, 27), (talisman, 1)], &[], 5, rc_level);
            let exited = runecraft_obs(ruins, &[(rune, 27), (talisman, 1)], &[], 5, rc_level);
            let mut deposited = runecraft_obs(
                bank,
                &[(talisman, 1)],
                &[(rune, 27), (r289_item_id("blankrune"), 173)],
                5,
                rc_level,
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut restocked = runecraft_obs(
                bank,
                &[(r289_item_id("blankrune"), 27), (talisman, 1)],
                &[(rune, 27), (r289_item_id("blankrune"), 146)],
                5,
                rc_level,
            );
            restocked.bank_open = true;
            restocked.bank_loaded = true;
            restocked.bank_generation = 1;
            let mut returned = runecraft_obs(
                ruins,
                &[(r289_item_id("blankrune"), 27), (talisman, 1)],
                &[],
                5,
                rc_level,
            );
            returned.bank_generation = 2;
            let mut further = runecraft_obs(altar, &[(rune, 27), (talisman, 1)], &[], 10, rc_level);
            further.bank_generation = 2;

            assert!(witness(
                case,
                &baseline,
                [
                    &withdrawn, &entered, &crafted, &exited, &deposited, &restocked, &returned,
                    &further,
                ]
            )
            .qualify()
            .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&withdrawn]).qualify().is_err());
            assert!(witness(case, &baseline, [&withdrawn, &entered])
                .qualify()
                .is_err());
            assert!(witness(case, &baseline, [&withdrawn, &entered, &crafted])
                .qualify()
                .is_err());
            assert!(
                witness(case, &baseline, [&withdrawn, &entered, &crafted, &exited])
                    .qualify()
                    .is_err()
            );
            assert!(witness(
                case,
                &baseline,
                [&withdrawn, &entered, &crafted, &exited, &deposited, &restocked, &returned]
            )
            .qualify()
            .is_err());

            let mut unclosed_return = returned.clone();
            unclosed_return.bank_generation = deposited.bank_generation;
            let mut unclosed_further = further.clone();
            unclosed_further.bank_generation = deposited.bank_generation;
            assert!(witness(
                case,
                &baseline,
                [
                    &withdrawn,
                    &entered,
                    &crafted,
                    &exited,
                    &deposited,
                    &restocked,
                    &unclosed_return,
                    &unclosed_further
                ]
            )
            .qualify()
            .is_err());

            let mut name_only = crafted.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Air rune".into(), 27);
            assert!(witness(
                case,
                &baseline,
                [
                    &withdrawn, &entered, &name_only, &exited, &deposited, &restocked, &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(witness(
                case,
                &baseline,
                [
                    &withdrawn, &entered, &crafted, &exited, &stale, &restocked, &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let mut xp_only = crafted.clone();
            xp_only.item_ids.remove(&rune);
            assert!(witness(
                case,
                &baseline,
                [
                    &withdrawn, &entered, &xp_only, &exited, &deposited, &restocked, &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let queued = entered.clone();
            assert!(witness(
                case,
                &baseline,
                [&withdrawn, &queued, &exited, &deposited, &restocked, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut wrong_obs = crafted.clone();
            wrong_obs.item_ids.insert(wrong, 1);
            assert!(witness(
                case,
                &baseline,
                [
                    &withdrawn, &entered, &wrong_obs, &exited, &deposited, &restocked, &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let mut noted = withdrawn.clone();
            noted.item_ids.insert(r289_item_id("cert_blankrune"), 27);
            noted.item_ids.remove(&r289_item_id("blankrune"));
            assert!(witness(
                case,
                &baseline,
                [
                    &noted, &entered, &crafted, &exited, &deposited, &restocked, &returned,
                    &further
                ]
            )
            .qualify()
            .is_err());

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(rune, 1);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }
    }

    #[test]
    fn catalog_failure_emits_accumulated_core_witness_and_latest_observation() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_eq!(
            accumulated_core(None),
            json!({"error": "no Start baseline"})
        );

        let baseline = runecraft_obs(VARROCK_EAST_BANK, &[], &[], 0, 9);
        let withdrawn = runecraft_obs(
            VARROCK_EAST_BANK,
            &[
                (r289_item_id("blankrune"), 27),
                (r289_item_id("earth_talisman"), 1),
            ],
            &[],
            0,
            9,
        );
        let entered = runecraft_obs(
            EARTH_ALTAR,
            &[
                (r289_item_id("blankrune"), 27),
                (r289_item_id("earth_talisman"), 1),
            ],
            &[],
            0,
            9,
        );
        let crafted = runecraft_obs(
            EARTH_ALTAR,
            &[
                (r289_item_id("earthrune"), 27),
                (r289_item_id("earth_talisman"), 1),
            ],
            &[],
            5,
            9,
        );
        let witness = witness(
            CoreCase::RuneCrafterEarth,
            &baseline,
            [&withdrawn, &entered, &crafted],
        );
        assert!(witness.qualify().is_err());
        let core = accumulated_core(Some(&witness));
        assert_eq!(
            core["error"],
            json!("rune_crafter_earth core post-Start delta incomplete")
        );
        assert!(core["witness"]["rune_crafter_cycle"]["crafted"].is_object());
        assert!(core["witness"]["rune_crafter_cycle"]["deposited"].is_null());
        assert_eq!(
            core["witness"]["rune_crafter_cycle"]["further"],
            json!(false)
        );
        assert_eq!(core["witness"]["latest"]["item_ids"]["557"], json!(27));
        assert_eq!(core["witness"]["latest"]["xp"]["runecraft"], json!(5));
        assert_eq!(core["witness"]["post_start_observations"], json!(3));
    }

    fn ardy_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        xp: i32,
        thieving: i32,
    ) -> Observation {
        let mut observation = observation(&[], &[("thieving", xp)], &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.levels.insert("thieving".into(), thieving);
        observation.levels.insert("hitpoints".into(), 40);
        observation
    }

    #[test]
    fn ardy_cakes_requires_stall_food_xp_fresh_deposit_return_and_further_steal() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(ardy_cakes_requires_stall_food_xp_fresh_deposit_return_and_further_steal_checks)
            .expect("spawn the Ardy cakes checks")
            .join()
            .expect("Ardy cakes checks");
    }

    fn ardy_cakes_requires_stall_food_xp_fresh_deposit_return_and_further_steal_checks() {
        let baseline = ardy_obs(
            ARDY_CAKES_STAND,
            &[(r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES)],
            &[],
            0,
            5,
        );
        validate_case_baseline(CoreCase::ArdyCakes, &baseline).unwrap();

        let stolen = ardy_obs(
            ARDY_CAKES_STAND,
            &[
                (r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES),
                (r289_item_id("cake"), 4),
                (r289_item_id("bread"), 2),
            ],
            &[],
            64,
            5,
        );
        let mut deposited = ardy_obs(
            ARDY_BANK,
            &[],
            &[
                (r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES),
                (r289_item_id("cake"), 4),
                (r289_item_id("bread"), 2),
            ],
            64,
            5,
        );
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut returned = ardy_obs(ARDY_CAKES_STAND, &[], &[], 64, 5);
        returned.bank_generation = 2;
        let mut further = ardy_obs(
            ARDY_CAKES_STAND,
            &[(r289_item_id("chocolate_slice"), 1)],
            &[],
            80,
            5,
        );
        further.bank_generation = 2;

        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&stolen, &deposited, &returned, &further]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::ArdyCakes, &baseline, [&baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::ArdyCakes, &baseline, [&stolen])
            .qualify()
            .is_err());
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&stolen, &deposited, &returned]
        )
        .qualify()
        .is_err());

        let mut unclosed_return = returned.clone();
        unclosed_return.bank_generation = deposited.bank_generation;
        let mut unclosed_further = further.clone();
        unclosed_further.bank_generation = deposited.bank_generation;
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&stolen, &deposited, &unclosed_return, &unclosed_further]
        )
        .qualify()
        .is_err());

        let mut name_only = stolen.clone();
        name_only.item_ids.clear();
        name_only.items.insert("Cake".into(), 4);
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&name_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut stale = deposited.clone();
        stale.bank_loaded = false;
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&stolen, &stale, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut closed = deposited.clone();
        closed.bank_open = false;
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&stolen, &closed, &returned, &further]
        )
        .qualify()
        .is_err());

        let xp_only = ardy_obs(ARDY_CAKES_STAND, &[], &[], 64, 5);
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&xp_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut wrong = stolen.clone();
        wrong.item_ids.insert(r289_item_id("chocolate_cake"), 1);
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&wrong, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut noted = stolen.clone();
        noted.item_ids.insert(r289_item_id("cert_cake"), 1);
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&noted, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("cake"), 1);
        assert!(validate_case_baseline(CoreCase::ArdyCakes, &seeded).is_err());
        let mut wrong_ballast = baseline.clone();
        wrong_ballast
            .item_ids
            .insert(r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES - 1);
        assert!(validate_case_baseline(CoreCase::ArdyCakes, &wrong_ballast).is_err());
        let mut missing_banked_ballast = deposited;
        missing_banked_ballast
            .bank_ids
            .remove(&r289_item_id("knife"));
        assert!(witness(
            CoreCase::ArdyCakes,
            &baseline,
            [&stolen, &missing_banked_ballast, &returned, &further]
        )
        .qualify()
        .is_err());
        let market = ardy_obs(ARDY_THIEVER_STAND, &[], &[], 0, 5);
        assert!(validate_case_baseline(CoreCase::ArdyCakes, &market).is_err());
    }

    #[test]
    fn ardy_thiever_requires_coins_xp_fresh_deposit_return_and_further_pickpocket() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(
                ardy_thiever_requires_coins_xp_fresh_deposit_return_and_further_pickpocket_checks,
            )
            .expect("spawn the Ardy thiever checks")
            .join()
            .expect("Ardy thiever checks");
    }

    fn ardy_thiever_requires_coins_xp_fresh_deposit_return_and_further_pickpocket_checks() {
        for (case, thieving) in [
            (CoreCase::ArdyThiever, 40),
            (CoreCase::ArdyThieverKnight, 55),
        ] {
            let baseline = ardy_obs(ARDY_THIEVER_STAND, &[], &[], 0, thieving);
            validate_case_baseline(case, &baseline).unwrap();

            let cakes_only = ardy_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("cake"), 1)],
                &[],
                16,
                thieving,
            );
            let pickpocketed = ardy_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("coins"), 30), (r289_item_id("cake"), 1)],
                &[],
                484,
                thieving,
            );
            let mut deposited = ardy_obs(
                ARDY_BANK,
                &[(r289_item_id("cake"), 1)],
                &[(r289_item_id("coins"), 30)],
                484,
                thieving,
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut returned = ardy_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("cake"), 1)],
                &[],
                484,
                thieving,
            );
            returned.bank_generation = 2;
            let mut further = ardy_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("coins"), 30), (r289_item_id("cake"), 1)],
                &[],
                952,
                thieving,
            );
            further.bank_generation = 2;

            assert!(witness(
                case,
                &baseline,
                [&pickpocketed, &deposited, &returned, &further]
            )
            .qualify()
            .is_ok());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&cakes_only]).qualify().is_err());
            assert!(witness(case, &baseline, [&pickpocketed]).qualify().is_err());
            assert!(
                witness(case, &baseline, [&pickpocketed, &deposited, &returned])
                    .qualify()
                    .is_err()
            );

            let mut unclosed_return = returned.clone();
            unclosed_return.bank_generation = deposited.bank_generation;
            let mut unclosed_further = further.clone();
            unclosed_further.bank_generation = deposited.bank_generation;
            assert!(witness(
                case,
                &baseline,
                [
                    &pickpocketed,
                    &deposited,
                    &unclosed_return,
                    &unclosed_further
                ]
            )
            .qualify()
            .is_err());

            let mut name_only = pickpocketed.clone();
            name_only.item_ids.clear();
            name_only.items.insert("Coins".into(), 30);
            assert!(witness(
                case,
                &baseline,
                [&name_only, &deposited, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut stale = deposited.clone();
            stale.bank_loaded = false;
            assert!(witness(
                case,
                &baseline,
                [&pickpocketed, &stale, &returned, &further]
            )
            .qualify()
            .is_err());
            let mut closed = deposited.clone();
            closed.bank_open = false;
            assert!(witness(
                case,
                &baseline,
                [&pickpocketed, &closed, &returned, &further]
            )
            .qualify()
            .is_err());

            let xp_only = ardy_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("cake"), 1)],
                &[],
                484,
                thieving,
            );
            assert!(
                witness(case, &baseline, [&xp_only, &deposited, &returned, &further])
                    .qualify()
                    .is_err()
            );

            let mut far = ardy_obs(
                (3185, 3440, 0),
                &[(r289_item_id("cake"), 1)],
                &[],
                484,
                thieving,
            );
            far.bank_generation = 2;
            let mut further_far = further.clone();
            further_far.tile = Some((3185, 3440, 0));
            assert!(witness(
                case,
                &baseline,
                [&pickpocketed, &deposited, &far, &further_far]
            )
            .qualify()
            .is_err());

            let mut seeded = baseline.clone();
            seeded.item_ids.insert(r289_item_id("coins"), 1);
            assert!(validate_case_baseline(case, &seeded).is_err());
        }

        let guard_low = ardy_obs(ARDY_THIEVER_STAND, &[], &[], 0, 39);
        assert!(validate_case_baseline(CoreCase::ArdyThiever, &guard_low).is_err());
        let knight_low = ardy_obs(ARDY_THIEVER_STAND, &[], &[], 0, 54);
        assert!(validate_case_baseline(CoreCase::ArdyThieverKnight, &knight_low).is_err());
        validate_case_baseline(
            CoreCase::ArdyThiever,
            &ardy_obs(ARDY_THIEVER_STAND, &[], &[], 0, 40),
        )
        .unwrap();
        assert!(validate_case_baseline(
            CoreCase::ArdyThieverKnight,
            &ardy_obs(ARDY_THIEVER_STAND, &[], &[], 0, 40)
        )
        .is_err());
    }

    fn resource_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        equipment_ids: &[(i32, i32)],
        xp: &[(&str, i32)],
        levels: &[(&str, i32)],
    ) -> Observation {
        let mut observation = observation(&[], xp, &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.equipment_ids = equipment_ids.iter().copied().collect();
        observation.magic_tree_ready = tile == GNOME_SOUTH_BANK_MAGIC_STAND;
        for (name, level) in levels {
            observation.levels.insert((*name).into(), *level);
            observation.effective_levels.insert((*name).into(), *level);
        }
        observation
    }

    fn flax_loc(id: i32, x: i32, z: i32, actions: &[&str]) -> LocView {
        LocView {
            typecode: 0,
            info: 0,
            id,
            name: Some("Flax".into()),
            description: None,
            actions: actions
                .iter()
                .map(|action| Some((*action).into()))
                .collect(),
            tile: WorldTile { x, z, level: 0 },
            distance: 0,
            layer: api::snapshot::LocLayer::Ground,
            shape: 10,
            angle: 0,
            width: 1,
            length: 1,
            footprint_width: 1,
            footprint_length: 1,
            block_walk: true,
            block_range: false,
            active: true,
            animation: -1,
            map_function: -1,
            map_scene: -1,
            force_approach: 0,
        }
    }

    #[test]
    fn flax_pick_failure_facts_include_all_scoped_locs_and_native_reachability() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut failure = resource_obs(
            SEERS_BANK,
            &[],
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[],
        );
        failure.bank_open = true;
        failure.bank_loaded = true;
        failure.bank_generation = 7;
        let scene = SceneView {
            available: true,
            base_x: 2710,
            base_z: 3430,
            level: 0,
            width: 64,
            height: 72,
            collision_flags: vec![0; 64 * 72],
        };
        let locs = [
            flax_loc(2646, 2741, 3444, &["Pick"]),
            flax_loc(2646, 2742, 3445, &["Examine", "Pick"]),
            flax_loc(2646, 2740, 3444, &["Examine"]),
            flax_loc(2646, 2754, 3444, &["Pick"]),
        ];

        let facts = flax_aio_pick_failure_facts(CoreCase::FlaxAioPick, &failure, &scene, &locs)
            .expect("FlaxAIO pick diagnostics");
        assert_eq!(facts.player_tile, Some(SEERS_BANK));
        assert_eq!(facts.field_center, FLAX_FIELD);
        assert_eq!(facts.field_scope, FLAX_FIELD_SCOPE);
        assert!(!facts.at_field);
        assert!(facts.bank_open);
        assert!(facts.bank_loaded);
        assert_eq!(facts.bank_generation, 7);
        assert!(facts.reachability_available);
        assert_eq!(
            facts.reachability_source,
            "api::query::SceneQuery::flood_reach().at(tile)"
        );
        assert_eq!(
            facts.adapter_query,
            "Reachability.canReach(tile,{adjacentOk:true,maxSteps:400})"
        );
        assert_eq!(facts.relevant_locs.len(), 2);
        assert!(facts.relevant_locs.iter().all(|loc| loc.reachable_adj));
        assert_eq!(facts.nearest_reachable, Some((2742, 3445, 0)));
        assert!(
            flax_aio_pick_failure_facts(CoreCase::FlaxAioSpin, &failure, &scene, &locs,).is_none()
        );
    }

    #[test]
    fn gnome_chop_requires_log_xp_upstairs_deposit_ground_return_and_further_chop() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(
                gnome_chop_requires_log_xp_upstairs_deposit_ground_return_and_further_chop_checks,
            )
            .expect("spawn the gnome chop checks")
            .join()
            .expect("gnome chop checks");
    }

    fn gnome_chop_requires_log_xp_upstairs_deposit_ground_return_and_further_chop_checks() {
        let levels = [("woodcutting", 75), ("fletching", 1)];
        let baseline = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 0)],
            &levels,
        );
        validate_case_baseline(CoreCase::GnomeChop, &baseline).unwrap();
        let mut missing_magic_tree = baseline.clone();
        missing_magic_tree.magic_tree_ready = false;
        assert!(validate_case_baseline(CoreCase::GnomeChop, &missing_magic_tree).is_err());

        let chopped = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                (r289_item_id("magic_logs"), 1),
            ],
            &[],
            &[],
            &[("woodcutting", 250)],
            &levels,
        );
        let mut deposited = resource_obs(
            GNOME_BANK_STAND,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[(r289_item_id("magic_logs"), 1)],
            &[],
            &[("woodcutting", 250)],
            &levels,
        );
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut returned = resource_obs(
            GNOME_BANK_STAIR_SOUTH,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 250)],
            &levels,
        );
        returned.bank_generation = 2;
        let mut further = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                (r289_item_id("magic_logs"), 1),
            ],
            &[],
            &[],
            &[("woodcutting", 500)],
            &levels,
        );
        further.bank_generation = 2;

        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&chopped, &deposited, &returned, &further]
        )
        .qualify()
        .is_ok());
        let mut missing_tool = chopped.clone();
        missing_tool.item_ids.remove(&r289_item_id("rune_axe"));
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&missing_tool, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut lost_ballast = chopped.clone();
        lost_ballast
            .item_ids
            .insert(r289_item_id("knife"), GNOME_BALLAST_KNIVES - 1);
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&lost_ballast, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        assert!(witness(CoreCase::GnomeChop, &baseline, [&baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::GnomeChop, &baseline, [&chopped])
            .qualify()
            .is_err());
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&chopped, &deposited, &returned]
        )
        .qualify()
        .is_err());

        let mut unclosed_return = returned.clone();
        unclosed_return.bank_generation = deposited.bank_generation;
        let mut unclosed_further = further.clone();
        unclosed_further.bank_generation = deposited.bank_generation;
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&chopped, &deposited, &unclosed_return, &unclosed_further]
        )
        .qualify()
        .is_err());

        let mut name_only = chopped.clone();
        name_only.item_ids.clear();
        name_only.items.insert("Magic logs".into(), 4);
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&name_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut stale = deposited.clone();
        stale.bank_loaded = false;
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&chopped, &stale, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut closed = deposited.clone();
        closed.bank_open = false;
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&chopped, &closed, &returned, &further]
        )
        .qualify()
        .is_err());

        let xp_only = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 250)],
            &levels,
        );
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&xp_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut wrong = chopped.clone();
        wrong.item_ids.insert(r289_item_id("magic_shortbow"), 1);
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&wrong, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut noted = chopped;
        noted.item_ids.insert(r289_item_id("cert_magic_logs"), 1);
        assert!(witness(
            CoreCase::GnomeChop,
            &baseline,
            [&noted, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("magic_logs"), 1);
        assert!(validate_case_baseline(CoreCase::GnomeChop, &seeded).is_err());
        let low = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 0)],
            &[("woodcutting", 74), ("fletching", 1)],
        );
        assert!(validate_case_baseline(CoreCase::GnomeChop, &low).is_err());
        let no_axe = resource_obs(
            GNOME_WEST_MAGICS,
            &[],
            &[],
            &[],
            &[("woodcutting", 0)],
            &levels,
        );
        assert!(validate_case_baseline(CoreCase::GnomeChop, &no_axe).is_err());
        let wielded = resource_obs(
            GNOME_WEST_MAGICS,
            &[(r289_item_id("knife"), GNOME_BALLAST_KNIVES)],
            &[],
            &[(r289_item_id("rune_axe"), 1)],
            &[("woodcutting", 0)],
            &levels,
        );
        validate_case_baseline(CoreCase::GnomeChop, &wielded).unwrap();
        let mut wrong_axe = baseline.clone();
        wrong_axe.item_ids.remove(&r289_item_id("rune_axe"));
        wrong_axe.item_ids.insert(r289_item_id("steel_axe"), 1);
        assert!(validate_case_baseline(CoreCase::GnomeChop, &wrong_axe).is_err());
        let mut too_few_knives = baseline.clone();
        too_few_knives
            .item_ids
            .insert(r289_item_id("knife"), GNOME_BALLAST_KNIVES - 1);
        assert!(validate_case_baseline(CoreCase::GnomeChop, &too_few_knives).is_err());
        let mut too_many_knives = baseline;
        too_many_knives
            .item_ids
            .insert(r289_item_id("knife"), GNOME_BALLAST_KNIVES + 1);
        assert!(validate_case_baseline(CoreCase::GnomeChop, &too_many_knives).is_err());
        let flax = resource_obs(
            FLAX_FIELD,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 0)],
            &levels,
        );
        assert!(validate_case_baseline(CoreCase::GnomeChop, &flax).is_err());
    }

    #[test]
    fn gnome_fletch_requires_unstrung_product_xp_deposit_return_and_further_chop() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (case, fletching, product, other) in [
            (
                CoreCase::GnomeFletchShort,
                80,
                r289_item_id("unstrung_magic_shortbow"),
                r289_item_id("unstrung_magic_longbow"),
            ),
            (
                CoreCase::GnomeFletchLong,
                85,
                r289_item_id("unstrung_magic_longbow"),
                r289_item_id("unstrung_magic_shortbow"),
            ),
        ] {
            let levels = [("woodcutting", 75), ("fletching", fletching)];
            let baseline = resource_obs(
                GNOME_WEST_MAGICS,
                &[
                    (r289_item_id("rune_axe"), 1),
                    (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                ],
                &[],
                &[],
                &[("woodcutting", 0), ("fletching", 0)],
                &levels,
            );
            validate_case_baseline(case, &baseline).unwrap();

            let chopped = resource_obs(
                GNOME_WEST_MAGICS,
                &[
                    (r289_item_id("rune_axe"), 1),
                    (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                    (r289_item_id("magic_logs"), 1),
                ],
                &[],
                &[],
                &[("woodcutting", 250), ("fletching", 0)],
                &levels,
            );
            let fletched = resource_obs(
                GNOME_WEST_MAGICS,
                &[
                    (r289_item_id("rune_axe"), 1),
                    (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                    (product, 1),
                ],
                &[],
                &[],
                &[("woodcutting", 250), ("fletching", 168)],
                &levels,
            );
            let mut deposited = resource_obs(
                GNOME_BANK_STAND,
                &[
                    (r289_item_id("rune_axe"), 1),
                    (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                ],
                &[(product, 1)],
                &[],
                &[("woodcutting", 250), ("fletching", 168)],
                &levels,
            );
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut returned = resource_obs(
                GNOME_BANK_STAIR_SOUTH,
                &[
                    (r289_item_id("rune_axe"), 1),
                    (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                ],
                &[],
                &[],
                &[("woodcutting", 250), ("fletching", 168)],
                &levels,
            );
            returned.bank_generation = 2;
            let mut further = resource_obs(
                GNOME_WEST_MAGICS,
                &[
                    (r289_item_id("rune_axe"), 1),
                    (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
                    (r289_item_id("magic_logs"), 1),
                ],
                &[],
                &[],
                &[("woodcutting", 500), ("fletching", 168)],
                &levels,
            );
            further.bank_generation = 2;

            assert!(witness(
                case,
                &baseline,
                [&chopped, &fletched, &deposited, &returned, &further]
            )
            .qualify()
            .is_ok());
            let mut lost_ballast = fletched.clone();
            lost_ballast
                .item_ids
                .insert(r289_item_id("knife"), GNOME_BALLAST_KNIVES - 1);
            assert!(witness(
                case,
                &baseline,
                [&chopped, &lost_ballast, &deposited, &returned, &further]
            )
            .qualify()
            .is_err());
            assert!(witness(case, &baseline, [&baseline]).qualify().is_err());
            assert!(witness(case, &baseline, [&chopped]).qualify().is_err());
            assert!(witness(case, &baseline, [&chopped, &fletched])
                .qualify()
                .is_err());
            assert!(witness(
                case,
                &baseline,
                [&chopped, &fletched, &deposited, &returned]
            )
            .qualify()
            .is_err());

            let mut strung = fletched.clone();
            strung.item_ids.insert(r289_item_id("magic_shortbow"), 1);
            assert!(witness(
                case,
                &baseline,
                [&chopped, &strung, &deposited, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut cross = fletched.clone();
            cross.item_ids.insert(other, 1);
            assert!(witness(
                case,
                &baseline,
                [&chopped, &cross, &deposited, &returned, &further]
            )
            .qualify()
            .is_err());

            let mut no_knife = baseline.clone();
            no_knife.item_ids.remove(&r289_item_id("knife"));
            assert!(validate_case_baseline(case, &no_knife).is_err());
            let mut wrong_knife_count = baseline.clone();
            wrong_knife_count
                .item_ids
                .insert(r289_item_id("knife"), GNOME_BALLAST_KNIVES - 1);
            assert!(validate_case_baseline(case, &wrong_knife_count).is_err());
        }

        let short_high = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 0), ("fletching", 0)],
            &[("woodcutting", 75), ("fletching", 85)],
        );
        assert!(validate_case_baseline(CoreCase::GnomeFletchShort, &short_high).is_err());
        validate_case_baseline(CoreCase::GnomeFletchLong, &short_high).unwrap();
        let long_low = resource_obs(
            GNOME_WEST_MAGICS,
            &[
                (r289_item_id("rune_axe"), 1),
                (r289_item_id("knife"), GNOME_BALLAST_KNIVES),
            ],
            &[],
            &[],
            &[("woodcutting", 0), ("fletching", 0)],
            &[("woodcutting", 75), ("fletching", 84)],
        );
        assert!(validate_case_baseline(CoreCase::GnomeFletchLong, &long_low).is_err());
        validate_case_baseline(CoreCase::GnomeFletchShort, &long_low).unwrap();
    }

    #[test]
    fn coal_trucks_requires_mining_xp_truck_deposit_not_bank_and_further_mine() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [("mining", 60)];
        let mut baseline = resource_obs(
            COAL_MINE,
            &[(steel_pickaxe_id(), 1), (r289_item_id("knife"), 26)],
            &[],
            &[],
            &[("mining", 0)],
            &levels,
        );
        baseline.combat_level = 55;
        validate_case_baseline(CoreCase::CoalTrucks, &baseline).unwrap();

        let mined = resource_obs(
            COAL_MINE,
            &[
                (steel_pickaxe_id(), 1),
                (r289_item_id("knife"), 26),
                (r289_item_id("coal"), 1),
            ],
            &[],
            &[],
            &[("mining", 1350)],
            &levels,
        );
        let trucked = resource_obs(
            COAL_MINE_TRUCK_STAND,
            &[(steel_pickaxe_id(), 1), (r289_item_id("knife"), 26)],
            &[],
            &[],
            &[("mining", 1350)],
            &levels,
        );
        let further = resource_obs(
            COAL_MINE,
            &[
                (steel_pickaxe_id(), 1),
                (r289_item_id("knife"), 26),
                (r289_item_id("coal"), 1),
            ],
            &[],
            &[],
            &[("mining", 1400)],
            &levels,
        );

        assert!(witness(
            CoreCase::CoalTrucks,
            &baseline,
            [&mined, &trucked, &further]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::CoalTrucks, &baseline, [&baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::CoalTrucks, &baseline, [&mined])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::CoalTrucks, &baseline, [&mined, &trucked])
            .qualify()
            .is_err());

        let mut name_only = mined.clone();
        name_only.item_ids.clear();
        name_only.items.insert("Coal".into(), 27);
        assert!(witness(
            CoreCase::CoalTrucks,
            &baseline,
            [&name_only, &trucked, &further]
        )
        .qualify()
        .is_err());

        let xp_only = resource_obs(
            COAL_MINE,
            &[(steel_pickaxe_id(), 1)],
            &[],
            &[],
            &[("mining", 1350)],
            &levels,
        );
        assert!(witness(
            CoreCase::CoalTrucks,
            &baseline,
            [&xp_only, &trucked, &further]
        )
        .qualify()
        .is_err());

        let mut banked = trucked.clone();
        banked.bank_open = true;
        banked.bank_loaded = true;
        banked.bank_generation = 1;
        banked.bank_ids.insert(r289_item_id("coal"), 27);
        banked.tile = Some(SEERS_BANK);
        assert!(
            witness(CoreCase::CoalTrucks, &baseline, [&mined, &banked, &further])
                .qualify()
                .is_err()
        );

        let mut noted = mined.clone();
        noted.item_ids.insert(r289_item_id("cert_coal"), 1);
        assert!(witness(
            CoreCase::CoalTrucks,
            &baseline,
            [&noted, &trucked, &further]
        )
        .qualify()
        .is_err());

        let mut lost_ballast = mined;
        lost_ballast
            .item_ids
            .insert(r289_item_id("knife"), COAL_BALLAST_KNIVES - 1);
        assert!(witness(
            CoreCase::CoalTrucks,
            &baseline,
            [&lost_ballast, &trucked, &further]
        )
        .qualify()
        .is_err());

        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("coal"), 1);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &seeded).is_err());
        let mut missing_ballast = baseline.clone();
        missing_ballast.item_ids.insert(r289_item_id("knife"), 25);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &missing_ballast).is_err());
        let mut excess_ballast = baseline;
        excess_ballast.item_ids.insert(r289_item_id("knife"), 27);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &excess_ballast).is_err());
        let low = resource_obs(
            COAL_MINE,
            &[(steel_pickaxe_id(), 1)],
            &[],
            &[],
            &[("mining", 0)],
            &[("mining", 29)],
        );
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &low).is_err());
        let no_pick = resource_obs(COAL_MINE, &[], &[], &[], &[("mining", 0)], &levels);
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &no_pick).is_err());
        let wrong_stand = resource_obs(
            SEERS_BANK,
            &[(steel_pickaxe_id(), 1)],
            &[],
            &[],
            &[("mining", 0)],
            &levels,
        );
        assert!(validate_case_baseline(CoreCase::CoalTrucks, &wrong_stand).is_err());
    }

    #[test]
    fn station_production_requires_xp_product_deposit_restock_return_and_further() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(station_production_requires_xp_product_deposit_restock_return_and_further_checks)
            .expect("spawn the station production checks")
            .join()
            .expect("station production checks");
    }

    fn station_production_requires_xp_product_deposit_restock_return_and_further_checks() {
        let cook_levels = [("cooking", COOKING_FIXTURE_LEVEL)];
        let baseline = resource_obs(
            CATHERBY_BANK,
            &[],
            &[],
            &[],
            &[("cooking", 0)],
            &cook_levels,
        );
        validate_case_baseline(CoreCase::CookBot, &baseline).unwrap();

        let withdrawn = resource_obs(
            CATHERBY_BANK,
            &[(r289_item_id("raw_salmon"), 28)],
            &[(r289_item_id("raw_salmon"), 28)],
            &[],
            &[("cooking", 0)],
            &cook_levels,
        );
        let produced = resource_obs(
            CATHERBY_RANGE_STAND,
            &[(r289_item_id("salmon"), 28)],
            &[(r289_item_id("raw_salmon"), 28)],
            &[],
            &[("cooking", 250)],
            &cook_levels,
        );
        let mut deposited = resource_obs(
            CATHERBY_BANK,
            &[],
            &[
                (r289_item_id("salmon"), 28),
                (r289_item_id("raw_salmon"), 28),
            ],
            &[],
            &[("cooking", 250)],
            &cook_levels,
        );
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut restocked = resource_obs(
            CATHERBY_BANK,
            &[(r289_item_id("raw_salmon"), 28)],
            &[(r289_item_id("salmon"), 28)],
            &[],
            &[("cooking", 250)],
            &cook_levels,
        );
        restocked.bank_open = true;
        restocked.bank_loaded = true;
        restocked.bank_generation = 1;
        let mut returned = resource_obs(
            CATHERBY_RANGE_STAND,
            &[(r289_item_id("raw_salmon"), 28)],
            &[],
            &[],
            &[("cooking", 250)],
            &cook_levels,
        );
        returned.bank_generation = 2;
        let mut further = resource_obs(
            CATHERBY_RANGE_STAND,
            &[(r289_item_id("salmon"), 1)],
            &[],
            &[],
            &[("cooking", 500)],
            &cook_levels,
        );
        further.bank_generation = 2;

        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &produced, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::CookBot, &baseline, [&baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::CookBot, &baseline, [&withdrawn])
            .qualify()
            .is_err());
        assert!(
            witness(CoreCase::CookBot, &baseline, [&withdrawn, &produced])
                .qualify()
                .is_err()
        );
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &produced, &deposited, &restocked, &returned]
        )
        .qualify()
        .is_err());

        let mut unclosed_return = returned.clone();
        unclosed_return.bank_generation = deposited.bank_generation;
        let mut unclosed_further = further.clone();
        unclosed_further.bank_generation = deposited.bank_generation;
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [
                &withdrawn,
                &produced,
                &deposited,
                &restocked,
                &unclosed_return,
                &unclosed_further
            ]
        )
        .qualify()
        .is_err());

        let mut name_only = produced.clone();
        name_only.item_ids.clear();
        name_only.items.insert("Salmon".into(), 28);
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &name_only, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut stale = deposited.clone();
        stale.bank_loaded = false;
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &produced, &stale, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut closed = deposited.clone();
        closed.bank_open = false;
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &produced, &closed, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        let xp_only = resource_obs(
            CATHERBY_RANGE_STAND,
            &[],
            &[],
            &[],
            &[("cooking", 250)],
            &cook_levels,
        );
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &xp_only, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        let no_consume = resource_obs(
            CATHERBY_RANGE_STAND,
            &[
                (r289_item_id("raw_salmon"), 28),
                (r289_item_id("salmon"), 1),
            ],
            &[],
            &[],
            &[("cooking", 250)],
            &cook_levels,
        );
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [
                &withdrawn,
                &no_consume,
                &deposited,
                &restocked,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());

        let mut wrong = produced.clone();
        wrong.item_ids.insert(r289_item_id("lobster"), 1);
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &wrong, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut noted = produced.clone();
        noted.item_ids.insert(r289_item_id("cert_salmon"), 1);
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &noted, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut burnt = produced;
        burnt.item_ids.insert(r289_item_id("burntfish2"), 1);
        assert!(witness(
            CoreCase::CookBot,
            &baseline,
            [&withdrawn, &burnt, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        let mut seeded = baseline;
        seeded.item_ids.insert(r289_item_id("salmon"), 1);
        assert!(validate_case_baseline(CoreCase::CookBot, &seeded).is_err());
        let low = resource_obs(
            CATHERBY_BANK,
            &[],
            &[],
            &[],
            &[("cooking", 0)],
            &[("cooking", 79)],
        );
        assert!(validate_case_baseline(CoreCase::CookBot, &low).is_err());
        let wrong_stand = resource_obs(
            CATHERBY_RANGE_STAND,
            &[],
            &[],
            &[],
            &[("cooking", 0)],
            &cook_levels,
        );
        assert!(validate_case_baseline(CoreCase::CookBot, &wrong_stand).is_err());

        let lobster_levels = [("cooking", COOKING_FIXTURE_LEVEL)];
        let lobster_baseline = resource_obs(
            CATHERBY_BANK,
            &[],
            &[],
            &[],
            &[("cooking", 0)],
            &lobster_levels,
        );
        validate_case_baseline(CoreCase::CookBotLobster, &lobster_baseline).unwrap();
        let lobster_withdrawn = resource_obs(
            CATHERBY_BANK,
            &[(r289_item_id("raw_lobster"), 28)],
            &[],
            &[],
            &[("cooking", 0)],
            &lobster_levels,
        );
        let lobster_produced = resource_obs(
            CATHERBY_RANGE_STAND,
            &[(r289_item_id("lobster"), 28)],
            &[],
            &[],
            &[("cooking", 250)],
            &lobster_levels,
        );
        let mut lobster_deposited = resource_obs(
            CATHERBY_BANK,
            &[],
            &[
                (r289_item_id("lobster"), 28),
                (r289_item_id("raw_lobster"), 28),
            ],
            &[],
            &[("cooking", 250)],
            &lobster_levels,
        );
        lobster_deposited.bank_open = true;
        lobster_deposited.bank_loaded = true;
        lobster_deposited.bank_generation = 1;
        let mut lobster_restocked = resource_obs(
            CATHERBY_BANK,
            &[(r289_item_id("raw_lobster"), 28)],
            &[(r289_item_id("lobster"), 28)],
            &[],
            &[("cooking", 250)],
            &lobster_levels,
        );
        lobster_restocked.bank_open = true;
        lobster_restocked.bank_loaded = true;
        lobster_restocked.bank_generation = 1;
        let mut lobster_returned = resource_obs(
            CATHERBY_RANGE_STAND,
            &[(r289_item_id("raw_lobster"), 28)],
            &[],
            &[],
            &[("cooking", 250)],
            &lobster_levels,
        );
        lobster_returned.bank_generation = 2;
        let mut lobster_further = resource_obs(
            CATHERBY_RANGE_STAND,
            &[(r289_item_id("lobster"), 1)],
            &[],
            &[],
            &[("cooking", 500)],
            &lobster_levels,
        );
        lobster_further.bank_generation = 2;
        assert!(witness(
            CoreCase::CookBotLobster,
            &lobster_baseline,
            [
                &lobster_withdrawn,
                &lobster_produced,
                &lobster_deposited,
                &lobster_restocked,
                &lobster_returned,
                &lobster_further
            ]
        )
        .qualify()
        .is_ok());
        let mut lobster_cross = lobster_produced;
        lobster_cross.item_ids.insert(r289_item_id("salmon"), 1);
        assert!(witness(
            CoreCase::CookBotLobster,
            &lobster_baseline,
            [
                &lobster_withdrawn,
                &lobster_cross,
                &lobster_deposited,
                &lobster_restocked,
                &lobster_returned,
                &lobster_further
            ]
        )
        .qualify()
        .is_err());

        let bronze_levels = [("smithing", 1)];
        let bronze_baseline = resource_obs(
            AL_KHARID_BANK,
            &[],
            &[],
            &[],
            &[("smithing", 0)],
            &bronze_levels,
        );
        validate_case_baseline(CoreCase::SmelterBot, &bronze_baseline).unwrap();
        let bronze_withdrawn = resource_obs(
            AL_KHARID_BANK,
            &[
                (r289_item_id("copper_ore"), 14),
                (r289_item_id("tin_ore"), 14),
            ],
            &[],
            &[],
            &[("smithing", 0)],
            &bronze_levels,
        );
        let bronze_produced = resource_obs(
            AL_KHARID_FURNACE,
            &[(r289_item_id("bronze_bar"), 14)],
            &[],
            &[],
            &[("smithing", 87)],
            &bronze_levels,
        );
        let mut bronze_deposited = resource_obs(
            AL_KHARID_BANK,
            &[],
            &[
                (r289_item_id("bronze_bar"), 14),
                (r289_item_id("copper_ore"), 42),
                (r289_item_id("tin_ore"), 42),
            ],
            &[],
            &[("smithing", 87)],
            &bronze_levels,
        );
        bronze_deposited.bank_open = true;
        bronze_deposited.bank_loaded = true;
        bronze_deposited.bank_generation = 1;
        let mut bronze_restocked = resource_obs(
            AL_KHARID_BANK,
            &[
                (r289_item_id("copper_ore"), 14),
                (r289_item_id("tin_ore"), 14),
            ],
            &[
                (r289_item_id("bronze_bar"), 14),
                (r289_item_id("copper_ore"), 28),
                (r289_item_id("tin_ore"), 28),
            ],
            &[],
            &[("smithing", 87)],
            &bronze_levels,
        );
        bronze_restocked.bank_open = true;
        bronze_restocked.bank_loaded = true;
        bronze_restocked.bank_generation = 1;
        let mut bronze_returned = resource_obs(
            AL_KHARID_FURNACE,
            &[
                (r289_item_id("copper_ore"), 14),
                (r289_item_id("tin_ore"), 14),
            ],
            &[],
            &[],
            &[("smithing", 87)],
            &bronze_levels,
        );
        bronze_returned.bank_generation = 2;
        let mut bronze_further = resource_obs(
            AL_KHARID_FURNACE,
            &[(r289_item_id("bronze_bar"), 1)],
            &[],
            &[],
            &[("smithing", 93)],
            &bronze_levels,
        );
        bronze_further.bank_generation = 2;
        assert!(witness(
            CoreCase::SmelterBot,
            &bronze_baseline,
            [
                &bronze_withdrawn,
                &bronze_produced,
                &bronze_deposited,
                &bronze_restocked,
                &bronze_returned,
                &bronze_further
            ]
        )
        .qualify()
        .is_ok());
        let mut bronze_wrong = bronze_produced;
        bronze_wrong.item_ids.insert(r289_item_id("steel_bar"), 1);
        assert!(witness(
            CoreCase::SmelterBot,
            &bronze_baseline,
            [
                &bronze_withdrawn,
                &bronze_wrong,
                &bronze_deposited,
                &bronze_restocked,
                &bronze_returned,
                &bronze_further
            ]
        )
        .qualify()
        .is_err());
        let low_smith = resource_obs(
            AL_KHARID_BANK,
            &[],
            &[],
            &[],
            &[("smithing", 0)],
            &[("smithing", 0)],
        );
        assert!(validate_case_baseline(CoreCase::SmelterBot, &low_smith).is_err());
        assert!(validate_case_baseline(CoreCase::SmelterBotSteel, &low_smith).is_err());
        validate_case_baseline(CoreCase::SmelterBot, &bronze_baseline).unwrap();
        assert!(validate_case_baseline(CoreCase::SmelterBotSteel, &bronze_baseline).is_err());

        let steel_levels = [("smithing", 30)];
        let steel_baseline = resource_obs(
            AL_KHARID_BANK,
            &[],
            &[],
            &[],
            &[("smithing", 0)],
            &steel_levels,
        );
        validate_case_baseline(CoreCase::SmelterBotSteel, &steel_baseline).unwrap();
        let steel_withdrawn = resource_obs(
            AL_KHARID_BANK,
            &[(r289_item_id("iron_ore"), 9), (r289_item_id("coal"), 18)],
            &[],
            &[],
            &[("smithing", 0)],
            &steel_levels,
        );
        let steel_produced = resource_obs(
            AL_KHARID_FURNACE,
            &[(r289_item_id("steel_bar"), 9)],
            &[],
            &[],
            &[("smithing", 157)],
            &steel_levels,
        );
        let mut steel_deposited = resource_obs(
            AL_KHARID_BANK,
            &[],
            &[
                (r289_item_id("steel_bar"), 9),
                (r289_item_id("iron_ore"), 47),
                (r289_item_id("coal"), 94),
            ],
            &[],
            &[("smithing", 157)],
            &steel_levels,
        );
        steel_deposited.bank_open = true;
        steel_deposited.bank_loaded = true;
        steel_deposited.bank_generation = 1;
        let mut steel_restocked = resource_obs(
            AL_KHARID_BANK,
            &[(r289_item_id("iron_ore"), 9), (r289_item_id("coal"), 18)],
            &[
                (r289_item_id("steel_bar"), 9),
                (r289_item_id("iron_ore"), 38),
                (r289_item_id("coal"), 76),
            ],
            &[],
            &[("smithing", 157)],
            &steel_levels,
        );
        steel_restocked.bank_open = true;
        steel_restocked.bank_loaded = true;
        steel_restocked.bank_generation = 1;
        let mut steel_returned = resource_obs(
            AL_KHARID_FURNACE,
            &[(r289_item_id("iron_ore"), 9), (r289_item_id("coal"), 18)],
            &[],
            &[],
            &[("smithing", 157)],
            &steel_levels,
        );
        steel_returned.bank_generation = 2;
        let mut steel_further = resource_obs(
            AL_KHARID_FURNACE,
            &[(r289_item_id("steel_bar"), 1)],
            &[],
            &[],
            &[("smithing", 175)],
            &steel_levels,
        );
        steel_further.bank_generation = 2;
        assert!(witness(
            CoreCase::SmelterBotSteel,
            &steel_baseline,
            [
                &steel_withdrawn,
                &steel_produced,
                &steel_deposited,
                &steel_restocked,
                &steel_returned,
                &steel_further
            ]
        )
        .qualify()
        .is_ok());

        let spin_levels = [("crafting", 1)];
        let spin_baseline = resource_obs(
            FLAX_SPINNER_BANK,
            &[],
            &[],
            &[],
            &[("crafting", 0)],
            &spin_levels,
        );
        validate_case_baseline(CoreCase::FlaxSpinner, &spin_baseline).unwrap();
        let spin_withdrawn = resource_obs(
            FLAX_SPINNER_BANK,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 0)],
            &spin_levels,
        );
        let spin_produced = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("bow_string"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &spin_levels,
        );
        let mut spin_deposited = resource_obs(
            FLAX_SPINNER_BANK,
            &[],
            &[(r289_item_id("bow_string"), 28), (r289_item_id("flax"), 28)],
            &[],
            &[("crafting", 420)],
            &spin_levels,
        );
        spin_deposited.bank_open = true;
        spin_deposited.bank_loaded = true;
        spin_deposited.bank_generation = 1;
        let mut spin_restocked = resource_obs(
            FLAX_SPINNER_BANK,
            &[(r289_item_id("flax"), 28)],
            &[(r289_item_id("bow_string"), 28)],
            &[],
            &[("crafting", 420)],
            &spin_levels,
        );
        spin_restocked.bank_open = true;
        spin_restocked.bank_loaded = true;
        spin_restocked.bank_generation = 1;
        let mut spin_returned = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &spin_levels,
        );
        spin_returned.bank_generation = 2;
        let mut spin_further = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("bow_string"), 1)],
            &[],
            &[],
            &[("crafting", 435)],
            &spin_levels,
        );
        spin_further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxSpinner,
            &spin_baseline,
            [
                &spin_withdrawn,
                &spin_produced,
                &spin_deposited,
                &spin_restocked,
                &spin_returned,
                &spin_further
            ]
        )
        .qualify()
        .is_ok());
        let mut wool = spin_produced.clone();
        wool.item_ids.insert(r289_item_id("ball_of_wool"), 1);
        assert!(witness(
            CoreCase::FlaxSpinner,
            &spin_baseline,
            [
                &spin_withdrawn,
                &wool,
                &spin_deposited,
                &spin_restocked,
                &spin_returned,
                &spin_further
            ]
        )
        .qualify()
        .is_err());
        let mut ground_return = resource_obs(
            FLAX_SPINNER_BANK,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &spin_levels,
        );
        ground_return.bank_generation = 2;
        let mut ground_further = resource_obs(
            FLAX_SPINNER_BANK,
            &[(r289_item_id("bow_string"), 1)],
            &[],
            &[],
            &[("crafting", 435)],
            &spin_levels,
        );
        ground_further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxSpinner,
            &spin_baseline,
            [
                &spin_withdrawn,
                &spin_produced,
                &spin_deposited,
                &spin_restocked,
                &ground_return,
                &ground_further
            ]
        )
        .qualify()
        .is_err());
        let mut seeded_string = spin_baseline;
        seeded_string.item_ids.insert(r289_item_id("bow_string"), 1);
        assert!(validate_case_baseline(CoreCase::FlaxSpinner, &seeded_string).is_err());
    }

    #[test]
    fn flax_aio_and_secondary_cycles_require_exact_ids_deposit_return_and_further() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(
                flax_aio_and_secondary_cycles_require_exact_ids_deposit_return_and_further_checks,
            )
            .expect("spawn the flax checks")
            .join()
            .expect("flax checks");
    }

    fn flax_aio_and_secondary_cycles_require_exact_ids_deposit_return_and_further_checks() {
        let craft = [("crafting", 1)];
        let aio_baseline = resource_obs(FLAX_FIELD, &[], &[], &[], &[("crafting", 0)], &craft);
        validate_case_baseline(CoreCase::FlaxAio, &aio_baseline).unwrap();
        let picked = resource_obs(
            FLAX_FIELD,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 0)],
            &craft,
        );
        let produced = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("bow_string"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        let mut deposited = resource_obs(
            FLAX_AIO_BANK,
            &[],
            &[(r289_item_id("bow_string"), 28)],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut returned = resource_obs(FLAX_FIELD, &[], &[], &[], &[("crafting", 420)], &craft);
        returned.bank_generation = 2;
        let mut further = resource_obs(
            FLAX_FIELD,
            &[(r289_item_id("flax"), 1)],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &produced, &deposited, &returned, &further]
        )
        .qualify()
        .is_ok());
        assert!(witness(CoreCase::FlaxAio, &aio_baseline, [&aio_baseline])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::FlaxAio, &aio_baseline, [&picked])
            .qualify()
            .is_err());
        assert!(
            witness(CoreCase::FlaxAio, &aio_baseline, [&picked, &produced])
                .qualify()
                .is_err()
        );
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &produced, &deposited, &returned]
        )
        .qualify()
        .is_err());
        let mut unclosed_return = returned.clone();
        unclosed_return.bank_generation = deposited.bank_generation;
        let mut unclosed_further = further.clone();
        unclosed_further.bank_generation = deposited.bank_generation;
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [
                &picked,
                &produced,
                &deposited,
                &unclosed_return,
                &unclosed_further
            ]
        )
        .qualify()
        .is_err());
        let no_consume = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("flax"), 28), (r289_item_id("bow_string"), 1)],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &no_consume, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        let xp_only = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &xp_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut wool = produced.clone();
        wool.item_ids.insert(r289_item_id("ball_of_wool"), 1);
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &wool, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut noted = produced.clone();
        noted.item_ids.insert(r289_item_id("cert_bow_string"), 1);
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &noted, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut name_only = produced;
        name_only.item_ids.clear();
        name_only.items.insert("Bow string".into(), 28);
        assert!(witness(
            CoreCase::FlaxAio,
            &aio_baseline,
            [&picked, &name_only, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());
        let mut seeded = aio_baseline;
        seeded.item_ids.insert(r289_item_id("bow_string"), 1);
        assert!(validate_case_baseline(CoreCase::FlaxAio, &seeded).is_err());

        let pick_baseline = flax_obs(FLAX_FIELD, &[], &[]);
        validate_case_baseline(CoreCase::FlaxAioPick, &pick_baseline).unwrap();
        let first = flax_obs(FLAX_FIELD, &[(r289_item_id("flax"), 28)], &[]);
        let mut pick_deposited = flax_obs(FLAX_AIO_BANK, &[], &[(r289_item_id("flax"), 28)]);
        pick_deposited.bank_open = true;
        pick_deposited.bank_loaded = true;
        pick_deposited.bank_generation = 1;
        let mut pick_returned = flax_obs(FLAX_FIELD, &[], &[]);
        pick_returned.bank_generation = 2;
        let mut pick_further = flax_obs(FLAX_FIELD, &[(r289_item_id("flax"), 1)], &[]);
        pick_further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxAioPick,
            &pick_baseline,
            [&first, &pick_deposited, &pick_returned, &pick_further]
        )
        .qualify()
        .is_ok());
        let mut spun = first;
        spun.item_ids.insert(r289_item_id("bow_string"), 1);
        assert!(witness(
            CoreCase::FlaxAioPick,
            &pick_baseline,
            [&spun, &pick_deposited, &pick_returned, &pick_further]
        )
        .qualify()
        .is_err());
        let mut seeded_pick = pick_baseline;
        seeded_pick.item_ids.insert(r289_item_id("flax"), 28);
        assert!(validate_case_baseline(CoreCase::FlaxAioPick, &seeded_pick).is_err());

        let spin_baseline = resource_obs(FLAX_AIO_BANK, &[], &[], &[], &[("crafting", 0)], &craft);
        validate_case_baseline(CoreCase::FlaxAioSpin, &spin_baseline).unwrap();
        let spin_withdrawn = resource_obs(
            FLAX_AIO_BANK,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 0)],
            &craft,
        );
        let spin_produced = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("bow_string"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        let mut spin_deposited = resource_obs(
            FLAX_AIO_BANK,
            &[],
            &[(r289_item_id("bow_string"), 28), (r289_item_id("flax"), 28)],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        spin_deposited.bank_open = true;
        spin_deposited.bank_loaded = true;
        spin_deposited.bank_generation = 1;
        let mut spin_restocked = resource_obs(
            FLAX_AIO_BANK,
            &[(r289_item_id("flax"), 28)],
            &[(r289_item_id("bow_string"), 28)],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        spin_restocked.bank_open = true;
        spin_restocked.bank_loaded = true;
        spin_restocked.bank_generation = 1;
        let mut spin_returned = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        spin_returned.bank_generation = 2;
        let mut spin_further = resource_obs(
            FLAX_SPINNER_WHEEL,
            &[(r289_item_id("bow_string"), 1)],
            &[],
            &[],
            &[("crafting", 435)],
            &craft,
        );
        spin_further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxAioSpin,
            &spin_baseline,
            [
                &spin_withdrawn,
                &spin_produced,
                &spin_deposited,
                &spin_restocked,
                &spin_returned,
                &spin_further
            ]
        )
        .qualify()
        .is_ok());
        let mut ground_return = resource_obs(
            FLAX_AIO_BANK,
            &[(r289_item_id("flax"), 28)],
            &[],
            &[],
            &[("crafting", 420)],
            &craft,
        );
        ground_return.bank_generation = 2;
        let mut ground_further = resource_obs(
            FLAX_AIO_BANK,
            &[(r289_item_id("bow_string"), 1)],
            &[],
            &[],
            &[("crafting", 435)],
            &craft,
        );
        ground_further.bank_generation = 2;
        assert!(witness(
            CoreCase::FlaxAioSpin,
            &spin_baseline,
            [
                &spin_withdrawn,
                &spin_produced,
                &spin_deposited,
                &spin_restocked,
                &ground_return,
                &ground_further
            ]
        )
        .qualify()
        .is_err());

        let egg_baseline = flax_obs(EGG_FIELD, &[], &[]);
        validate_case_baseline(CoreCase::HerbloreSecondaries, &egg_baseline).unwrap();
        let taken = flax_obs(EGG_FIELD, &[(r289_item_id("red_spiders_eggs"), 18)], &[]);
        let mut egg_deposited = flax_obs(EGG_FIELD, &[], &[(r289_item_id("red_spiders_eggs"), 18)]);
        egg_deposited.bank_open = true;
        egg_deposited.bank_loaded = true;
        egg_deposited.bank_generation = 1;
        let mut egg_returned = flax_obs(EGG_FIELD, &[], &[]);
        egg_returned.bank_generation = 2;
        let mut egg_further = flax_obs(EGG_FIELD, &[(r289_item_id("red_spiders_eggs"), 1)], &[]);
        egg_further.bank_generation = 2;
        assert!(witness(
            CoreCase::HerbloreSecondaries,
            &egg_baseline,
            [&taken, &egg_deposited, &egg_returned, &egg_further]
        )
        .qualify()
        .is_ok());
        assert!(
            witness(CoreCase::HerbloreSecondaries, &egg_baseline, [&taken])
                .qualify()
                .is_err()
        );
        let mut mixed = taken.clone();
        mixed.item_ids.insert(r289_item_id("eye_of_newt"), 1);
        assert!(witness(
            CoreCase::HerbloreSecondaries,
            &egg_baseline,
            [&mixed, &egg_deposited, &egg_returned, &egg_further]
        )
        .qualify()
        .is_err());
        let mut noted_egg = taken;
        noted_egg
            .item_ids
            .insert(r289_item_id("cert_red_spiders_eggs"), 1);
        assert!(witness(
            CoreCase::HerbloreSecondaries,
            &egg_baseline,
            [&noted_egg, &egg_deposited, &egg_returned, &egg_further]
        )
        .qualify()
        .is_err());
        let mut seeded_egg = egg_baseline;
        seeded_egg
            .item_ids
            .insert(r289_item_id("red_spiders_eggs"), 1);
        assert!(validate_case_baseline(CoreCase::HerbloreSecondaries, &seeded_egg).is_err());

        let newt_baseline = flax_obs(BETTY_SHOP, &[], &[]);
        validate_case_baseline(CoreCase::HerbloreSecondariesNewt, &newt_baseline).unwrap();
        let coins_held = flax_obs(BETTY_SHOP, &[(r289_item_id("coins"), 5000)], &[]);
        let bought = flax_obs(
            BETTY_SHOP,
            &[
                (r289_item_id("coins"), 4900),
                (r289_item_id("eye_of_newt"), 10),
            ],
            &[],
        );
        let mut newt_deposited = flax_obs(
            BETTY_SHOP,
            &[(r289_item_id("coins"), 4900)],
            &[(r289_item_id("eye_of_newt"), 10)],
        );
        newt_deposited.bank_open = true;
        newt_deposited.bank_loaded = true;
        newt_deposited.bank_generation = 1;
        let mut newt_returned = flax_obs(BETTY_SHOP, &[(r289_item_id("coins"), 4900)], &[]);
        newt_returned.bank_generation = 2;
        let mut newt_further = flax_obs(
            BETTY_SHOP,
            &[
                (r289_item_id("coins"), 4800),
                (r289_item_id("eye_of_newt"), 1),
            ],
            &[],
        );
        newt_further.bank_generation = 2;
        assert!(witness(
            CoreCase::HerbloreSecondariesNewt,
            &newt_baseline,
            [
                &coins_held,
                &bought,
                &newt_deposited,
                &newt_returned,
                &newt_further
            ]
        )
        .qualify()
        .is_ok());
        let no_spend = flax_obs(
            BETTY_SHOP,
            &[
                (r289_item_id("coins"), 5000),
                (r289_item_id("eye_of_newt"), 10),
            ],
            &[],
        );
        let mut no_spend_deposited = flax_obs(
            BETTY_SHOP,
            &[(r289_item_id("coins"), 5000)],
            &[(r289_item_id("eye_of_newt"), 10)],
        );
        no_spend_deposited.bank_open = true;
        no_spend_deposited.bank_loaded = true;
        no_spend_deposited.bank_generation = 1;
        let mut no_spend_returned = flax_obs(BETTY_SHOP, &[(r289_item_id("coins"), 5000)], &[]);
        no_spend_returned.bank_generation = 2;
        let mut no_spend_further = flax_obs(
            BETTY_SHOP,
            &[
                (r289_item_id("coins"), 5000),
                (r289_item_id("eye_of_newt"), 1),
            ],
            &[],
        );
        no_spend_further.bank_generation = 2;
        assert!(witness(
            CoreCase::HerbloreSecondariesNewt,
            &newt_baseline,
            [
                &coins_held,
                &no_spend,
                &no_spend_deposited,
                &no_spend_returned,
                &no_spend_further
            ]
        )
        .qualify()
        .is_err());
        let mut mixed_buy = bought;
        mixed_buy
            .item_ids
            .insert(r289_item_id("red_spiders_eggs"), 1);
        assert!(witness(
            CoreCase::HerbloreSecondariesNewt,
            &newt_baseline,
            [
                &coins_held,
                &mixed_buy,
                &newt_deposited,
                &newt_returned,
                &newt_further
            ]
        )
        .qualify()
        .is_err());
        let mut seeded_newt = newt_baseline;
        seeded_newt.item_ids.insert(r289_item_id("eye_of_newt"), 1);
        assert!(validate_case_baseline(CoreCase::HerbloreSecondariesNewt, &seeded_newt).is_err());
    }

    #[test]
    fn prepared_remaining_combat_cases_keep_branch_specific_strict_specs() {
        if !api::test_support::game_data_available() {
            return;
        }
        let special = CoreCase::parse("green_dragon_special_prepared").unwrap();
        assert_eq!(special.card_name(), "GreenDragon");
        let special_spec = combat_spec(special).unwrap();
        assert_eq!(special_spec.consumable, CombatConsumable::Special);
        assert_eq!(special_spec.food_count, 12);
        assert!(combat_bank_spec(special).is_none());

        let potions = CoreCase::parse("green_dragon_potions_prepared").unwrap();
        assert_eq!(potions.card_name(), "GreenDragon");
        let potions_spec = combat_spec(potions).unwrap();
        assert_eq!(potions_spec.consumable, CombatConsumable::Potions);
        assert_eq!(potions_spec.food_count, 12);
        assert!(combat_bank_spec(potions).is_none());

        let green_bank = CoreCase::parse("green_dragon_bank_prepared").unwrap();
        let green_bank_spec = combat_spec(green_bank).unwrap();
        assert_eq!(green_bank_spec.food_count, 26);
        assert_eq!(green_bank_spec.loot, CombatLoot::DragonBonesOrHide);
        let green_trip = combat_bank_spec(green_bank).unwrap();
        assert!(green_trip.require_combat);
        assert_eq!(
            green_trip.deposit,
            &[
                r289_item_id("dragon_bones"),
                r289_item_id("dragonhide_green")
            ]
        );
        assert_eq!(green_trip.restock_count, None);

        let green_default = CoreCase::parse("green_dragon_bank_default_prepared").unwrap();
        assert_eq!(green_default.card_name(), "GreenDragon");
        let green_default_spec = combat_spec(green_default).unwrap();
        assert_eq!(green_default_spec.food_count, 26);
        assert_eq!(green_default_spec.loot, CombatLoot::DragonBonesAndHide);
        let green_default_trip = combat_bank_spec(green_default).unwrap();
        assert!(green_default_trip.require_combat);
        assert_eq!(
            green_default_trip.deposit,
            &[r289_item_id("dragonhide_green")]
        );
        assert_eq!(
            green_default_trip.restock_count,
            Some(GREEN_DRAGON_BANK_PREPARED_RESTOCK)
        );

        let moss_prepared = CoreCase::parse("moss_giant_prepared").unwrap();
        assert_eq!(moss_prepared.card_name(), "MossGiant");
        let moss_spec = combat_spec(moss_prepared).unwrap();
        assert_eq!(moss_spec.food_count, MOSS_GIANT_FOOD);
        assert_eq!(moss_spec.weapon_id, r289_item_id("rune_scimitar"));
        assert_eq!(moss_spec.loot, CombatLoot::BigBones);
        assert!(combat_bank_spec(moss_prepared).is_none());

        let moss_dart = CoreCase::parse("moss_giant_dart").unwrap();
        assert_eq!(moss_dart.card_name(), "MossGiant");
        let dart_spec = combat_spec(moss_dart).unwrap();
        assert_eq!(dart_spec.weapon_id, r289_item_id("bronze_dart"));
        assert_eq!(dart_spec.projectile, Some(r289_item_id("bronze_dart")));
        assert_eq!(dart_spec.style, CombatStyleWitness::Ranged);
        assert_eq!(dart_spec.loot, CombatLoot::None);
        assert!(combat_bank_spec(moss_dart).is_none());

        let mage = CoreCase::parse("green_dragon_mage_prepared").unwrap();
        assert_eq!(mage.card_name(), "GreenDragon");
        let mage_spec = combat_spec(mage).unwrap();
        assert_eq!(mage_spec.style, CombatStyleWitness::FireStrike);
        assert_eq!(mage_spec.weapon_id, r289_item_id("staff_of_fire"));
        assert_eq!(mage_spec.food_count, GREEN_DRAGON_FOOD);
        assert_eq!(mage_spec.extra, CombatExtra::WornShield);
        assert_eq!(mage_spec.loot, CombatLoot::None);
        assert!(combat_bank_spec(mage).is_none());

        let camelot = CoreCase::parse("fire_giant_camelot_prepared").unwrap();
        assert_eq!(camelot.card_name(), "FireGiant");
        let camelot_trip = combat_bank_spec(camelot).unwrap();
        assert!(camelot_trip.require_combat);
        assert!(camelot_trip.via_magic);
        assert_eq!(camelot_trip.via, Some(CAMELOT_TELE_LAND));
        assert_eq!(camelot_trip.stand, SEERS_BANK);
        assert_eq!(
            camelot_trip.restock_count,
            Some(FIRE_GIANT_CAMELOT_PREPARED_RESTOCK)
        );
        assert_ne!(camelot_trip.via, Some(FIRE_GIANT_WASH));
        let barrel = combat_bank_spec(CoreCase::FireGiantBankPrepared).unwrap();
        assert_eq!(barrel.restock_count, Some(FIRE_GIANT_BANK_PREPARED_RESTOCK));
        assert_eq!(barrel.via, Some(FIRE_GIANT_WASH));
        assert!(!barrel.via_magic);
        assert_ne!(
            camelot_trip.restock_count, barrel.restock_count,
            "Camelot observer restock line stays separate from barrel 25"
        );

        let hill_prepared = CoreCase::parse("hill_giant_bank_prepared").unwrap();
        assert_eq!(hill_prepared.card_name(), "HillGiant");
        let hill_spec = combat_spec(hill_prepared).unwrap();
        assert_eq!(hill_spec.food_count, HILL_GIANT_FOOD);
        assert_eq!(hill_spec.weapon_id, r289_item_id("adamant_scimitar"));
        assert_eq!(hill_spec.loot, CombatLoot::BigBonesOrLimpwurt);
        let hill_trip = combat_bank_spec(hill_prepared).unwrap();
        assert!(hill_trip.require_combat);
        assert_eq!(
            hill_trip.deposit,
            &[r289_item_id("big_bones"), r289_item_id("limpwurt_root")]
        );
        assert_eq!(
            hill_trip.restock_count,
            Some(HILL_GIANT_BANK_PREPARED_RESTOCK)
        );

        let tele = CoreCase::parse("green_dragon_tele").unwrap();
        let tele_spec = combat_spec(tele).unwrap();
        assert_eq!(tele_spec.food_count, 0);
        assert_eq!(tele_spec.loot, CombatLoot::None);
        let tele_trip = combat_bank_spec(tele).unwrap();
        assert!(!tele_trip.require_combat);
        assert!(tele_trip.via_magic);
        assert_eq!(tele_trip.via, Some(VARROCK_TELE_LAND));

        let fire_bank = CoreCase::parse("fire_giant_bank_prepared").unwrap();
        assert_eq!(fire_bank.card_name(), "FireGiant");
        let fire_spec = combat_spec(fire_bank).unwrap();
        assert_eq!(fire_spec.food_count, FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD);
        assert_eq!(fire_spec.loot, CombatLoot::BigBones);
        let fire_trip = combat_bank_spec(fire_bank).unwrap();
        assert!(fire_trip.require_combat);
        assert_eq!(fire_trip.via, Some(FIRE_GIANT_WASH));
    }

    #[test]
    fn prepared_remaining_combat_baselines_fail_closed_on_exact_profile_and_branch_trigger() {
        if !api::test_support::game_data_available() {
            return;
        }
        let armour = [
            (r289_item_id("rune_chainbody"), 1),
            (r289_item_id("rune_platelegs"), 1),
            (r289_item_id("rune_full_helm"), 1),
        ];
        let levels = [
            ("attack", 70),
            ("strength", 70),
            ("defence", 70),
            ("hitpoints", 70),
        ];
        let bank_levels = [
            ("attack", 99),
            ("strength", 99),
            ("defence", 99),
            ("hitpoints", 99),
        ];
        let mut potions_gear = armour.to_vec();
        potions_gear.push((r289_item_id("antidragonbreathshield"), 1));
        let potions = branch_obs(
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lobster"), 12),
                (r289_item_id("rune_scimitar"), 1),
                (r289_item_id("3dose2attack"), 1),
                (r289_item_id("3dose2strength"), 1),
            ],
            &potions_gear,
            &[("strength", 0)],
            &levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::GreenDragonPotionsPrepared, &potions).unwrap();
        let mut missing_potion = potions.clone();
        missing_potion
            .item_ids
            .remove(&r289_item_id("3dose2attack"));
        assert!(
            validate_case_baseline(CoreCase::GreenDragonPotionsPrepared, &missing_potion).is_err()
        );

        let mut green_gear = armour.to_vec();
        green_gear.extend([
            (r289_item_id("rune_scimitar"), 1),
            (r289_item_id("antidragonbreathshield"), 1),
        ]);
        let green_bank = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), 26)],
            &green_gear,
            &[("strength", 0)],
            &bank_levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::GreenDragonBankPrepared, &green_bank).unwrap();
        validate_case_baseline(CoreCase::GreenDragonBankDefaultPrepared, &green_bank).unwrap();
        let mut seeded_dragon_loot = green_bank.clone();
        seeded_dragon_loot
            .item_ids
            .insert(r289_item_id("dragon_bones"), 1);
        assert!(
            validate_case_baseline(CoreCase::GreenDragonBankPrepared, &seeded_dragon_loot).is_err()
        );
        assert!(
            validate_case_baseline(
                CoreCase::GreenDragonBankDefaultPrepared,
                &seeded_dragon_loot
            )
            .is_err(),
            "default-loot Green rejects seeded bones as earned hide"
        );
        let mut seeded_hide = green_bank.clone();
        seeded_hide
            .item_ids
            .insert(r289_item_id("dragonhide_green"), 1);
        assert!(
            validate_case_baseline(CoreCase::GreenDragonBankDefaultPrepared, &seeded_hide).is_err(),
            "default-loot Green rejects seeded hide"
        );

        let mut tele_levels = bank_levels.to_vec();
        tele_levels.push(("magic", 25));
        let tele = branch_obs(
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lawrune"), 3),
                (r289_item_id("airrune"), 9),
                (r289_item_id("firerune"), 3),
            ],
            &green_gear,
            &[("strength", 0), ("magic", 0)],
            &tele_levels,
            &[("hitpoints", 70)],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::GreenDragonTele, &tele).unwrap();
        let mut fed = tele.clone();
        fed.item_ids.insert(r289_item_id("lobster"), 1);
        assert!(validate_case_baseline(CoreCase::GreenDragonTele, &fed).is_err());
        let mut fragile = tele.clone();
        fragile.effective_levels.insert("hitpoints".into(), 1);
        assert!(
            validate_case_baseline(CoreCase::GreenDragonTele, &fragile).is_err(),
            "the prepared teleport rejects the death-prone upstream 1-HP regression seed"
        );
        let mut outside_configured_panic = tele.clone();
        outside_configured_panic
            .effective_levels
            .insert("hitpoints".into(), 99);
        assert!(
            validate_case_baseline(CoreCase::GreenDragonTele, &outside_configured_panic).is_err(),
            "full 99/99 HP would bypass Escape and take the direct BankRun"
        );

        let mut fire_gear = armour.to_vec();
        fire_gear.push((r289_item_id("rune_scimitar"), 1));
        let fire_bank = branch_obs(
            FIRE_GIANT_ROOM,
            &[
                (
                    r289_item_id("lobster"),
                    FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD,
                ),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
            ],
            &fire_gear,
            &[("strength", 0)],
            &bank_levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::FireGiantBankPrepared, &fire_bank).unwrap();
        let mut seeded_big_bones = fire_bank.clone();
        seeded_big_bones
            .item_ids
            .insert(r289_item_id("big_bones"), 1);
        assert!(
            validate_case_baseline(CoreCase::FireGiantBankPrepared, &seeded_big_bones).is_err()
        );
        let mut full_initial_pack = fire_bank.clone();
        full_initial_pack
            .item_ids
            .insert(r289_item_id("lobster"), FIRE_GIANT_BANK_PREPARED_RESTOCK);
        assert!(
            validate_case_baseline(CoreCase::FireGiantBankPrepared, &full_initial_pack).is_err(),
            "the 25-Lobster restock is not the one-Lobster Start baseline"
        );
        let mut no_amulet = fire_bank.clone();
        no_amulet
            .item_ids
            .remove(&r289_item_id("glarials_amulet_waterfall_quest"));
        assert!(
            validate_case_baseline(CoreCase::FireGiantBankPrepared, &no_amulet).is_err(),
            "prepared FireGiant still requires Glarial's amulet"
        );
        let mut no_rope = fire_bank.clone();
        no_rope.item_ids.remove(&r289_item_id("rope"));
        assert!(
            validate_case_baseline(CoreCase::FireGiantBankPrepared, &no_rope).is_err(),
            "prepared FireGiant still requires rope"
        );

        let moss_levels = [
            ("attack", 70),
            ("strength", 70),
            ("defence", 70),
            ("hitpoints", 70),
        ];
        let moss = branch_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[
                (r289_item_id("rune_scimitar"), 1),
                (r289_item_id("rune_chainbody"), 1),
                (r289_item_id("rune_platelegs"), 1),
                (r289_item_id("rune_full_helm"), 1),
            ],
            &[("strength", 0)],
            &moss_levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::MossGiantPrepared, &moss).unwrap();
        let mut moss_defence1 = moss.clone();
        moss_defence1.levels.insert("defence".into(), 1);
        assert!(
            validate_case_baseline(CoreCase::MossGiantPrepared, &moss_defence1).is_err(),
            "prepared Moss does not reuse the original Defence-1 fixture"
        );
        let mut moss_seeded = moss.clone();
        moss_seeded.item_ids.insert(r289_item_id("big_bones"), 1);
        assert!(validate_case_baseline(CoreCase::MossGiantPrepared, &moss_seeded).is_err());

        let hill = branch_obs(
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[
                (r289_item_id("adamant_scimitar"), 1),
                (r289_item_id("rune_chainbody"), 1),
                (r289_item_id("rune_platelegs"), 1),
                (r289_item_id("rune_full_helm"), 1),
            ],
            &[("strength", 0)],
            &moss_levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::HillGiantBankPrepared, &hill).unwrap();
        let mut hill_seeded = hill.clone();
        hill_seeded.item_ids.insert(r289_item_id("big_bones"), 1);
        assert!(validate_case_baseline(CoreCase::HillGiantBankPrepared, &hill_seeded).is_err());
        let mut hill_limpwurt = hill.clone();
        hill_limpwurt
            .item_ids
            .insert(r289_item_id("limpwurt_root"), 1);
        assert!(validate_case_baseline(CoreCase::HillGiantBankPrepared, &hill_limpwurt).is_err());

        for (case, baseline) in [
            (CoreCase::GreenDragonPotionsPrepared, potions),
            (CoreCase::GreenDragonBankPrepared, green_bank.clone()),
            (CoreCase::GreenDragonBankDefaultPrepared, green_bank),
            (CoreCase::GreenDragonTele, tele),
            (CoreCase::FireGiantBankPrepared, fire_bank),
            (CoreCase::MossGiantPrepared, moss),
            (CoreCase::HillGiantBankPrepared, hill),
        ] {
            let mut wrong_level = baseline.clone();
            wrong_level.levels.insert("defence".into(), 69);
            assert!(validate_case_baseline(case, &wrong_level).is_err());
            let mut missing_armour = baseline;
            missing_armour
                .equipment_ids
                .remove(&r289_item_id("rune_chainbody"));
            assert!(validate_case_baseline(case, &missing_armour).is_err());
        }
    }

    #[test]
    fn enabled_combat_option_observers_reject_false_positive_witnesses() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(enabled_combat_option_observers_reject_false_positive_witnesses_checks)
            .expect("spawn the combat option checks")
            .join()
            .expect("combat option checks");
    }

    fn enabled_combat_option_observers_reject_false_positive_witnesses_checks() {
        let dart_case = CoreCase::MossGiantDart;
        let mut dart_baseline = resource_obs(
            MOSS_GIANT_BANK,
            &[],
            &[
                (r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY),
                (r289_item_id("lobster"), MOSS_GIANT_DART_BANK_FOOD),
            ],
            &[],
            &[("ranged", 0)],
            &[
                ("ranged", MOSS_GIANT_DART_RANGED),
                ("defence", COMBAT_ATTACK_LEVEL),
                ("hitpoints", COMBAT_ATTACK_LEVEL),
            ],
        );
        dart_baseline.bank_open = true;
        dart_baseline.bank_loaded = true;
        validate_case_baseline(dart_case, &dart_baseline).unwrap();

        let mut worn_start = dart_baseline.clone();
        worn_start
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), 80);
        worn_start.bank_ids.remove(&r289_item_id("bronze_dart"));
        assert!(
            validate_case_baseline(dart_case, &worn_start).is_err(),
            "worn-gear combat_baseline_ready must not qualify bank-only dart Start"
        );
        let mut closed_bank = dart_baseline.clone();
        closed_bank.bank_open = false;
        closed_bank.bank_loaded = false;
        closed_bank.bank_ids.clear();
        assert!(
            validate_case_baseline(dart_case, &closed_bank).is_err(),
            "closed snapshots drop bank_ids and cannot prove the dart fixture"
        );
        let mut wrong_ammo_bank = dart_baseline.clone();
        wrong_ammo_bank
            .bank_ids
            .insert(r289_item_id("rune_arrow"), 1);
        assert!(validate_case_baseline(dart_case, &wrong_ammo_bank).is_err());

        let dart_spec = combat_spec(dart_case).unwrap();
        let mut dart_pack = dart_baseline.clone();
        dart_pack.tile = Some(MOSS_GIANT_SAFESPOT);
        dart_pack.bank_open = false;
        dart_pack.bank_loaded = false;
        dart_pack
            .item_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY);
        let mut dart_worn = dart_pack.clone();
        dart_worn.item_ids.remove(&r289_item_id("bronze_dart"));
        dart_worn
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY);
        dart_worn.varps.insert(COMBAT_MODE_VARP, RAPID_COMBAT_MODE);
        let mut dart_field = dart_worn.clone();
        dart_field
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY - 1);
        dart_field.xp.insert("ranged".into(), 12);
        dart_field.npc_facts = vec![combat_npc(4, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)];
        dart_field.local_in_combat = true;
        dart_field.local_target_npc = Some(4);
        let dart_ok = witness(
            dart_case,
            &dart_baseline,
            [&dart_pack, &dart_worn, &dart_field],
        );
        assert!(dart_ok.cycles.combat_dart_branch_cycle.qualified());
        assert!(
            !dart_ok
                .cycles
                .combat_dart_branch_cycle
                .combat
                .qualified(dart_spec),
            "one engagement must not satisfy generic qualified()"
        );
        assert!(dart_ok.qualify().is_ok());

        let mut dart_bank_pull = dart_baseline.clone();
        dart_bank_pull.tile = Some(MOSS_GIANT_SAFESPOT);
        dart_bank_pull.bank_open = true;
        dart_bank_pull.bank_loaded = true;
        dart_bank_pull
            .bank_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY - 1);
        dart_bank_pull
            .item_ids
            .insert(r289_item_id("bronze_dart"), 1);
        let mut dart_worn_from_bank = dart_bank_pull.clone();
        dart_worn_from_bank.bank_open = false;
        dart_worn_from_bank.bank_loaded = false;
        dart_worn_from_bank.bank_ids.clear();
        dart_worn_from_bank
            .item_ids
            .remove(&r289_item_id("bronze_dart"));
        dart_worn_from_bank
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY);
        dart_worn_from_bank
            .varps
            .insert(COMBAT_MODE_VARP, RAPID_COMBAT_MODE);
        let mut dart_field_from_bank = dart_worn_from_bank.clone();
        dart_field_from_bank
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY - 1);
        dart_field_from_bank.xp.insert("ranged".into(), 12);
        dart_field_from_bank.npc_facts =
            vec![combat_npc(4, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)];
        dart_field_from_bank.local_in_combat = true;
        dart_field_from_bank.local_target_npc = Some(4);
        assert!(witness(
            dart_case,
            &dart_baseline,
            [&dart_bank_pull, &dart_worn_from_bank, &dart_field_from_bank]
        )
        .cycles
        .combat_dart_branch_cycle
        .qualified());

        let mut dart_worn_only = dart_baseline.clone();
        dart_worn_only.tile = Some(MOSS_GIANT_SAFESPOT);
        dart_worn_only.bank_open = true;
        dart_worn_only.bank_loaded = true;
        dart_worn_only
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY);
        let mut dart_worn_only_field = dart_worn_only.clone();
        dart_worn_only_field
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY - 1);
        dart_worn_only_field.xp.insert("ranged".into(), 12);
        dart_worn_only_field.npc_facts =
            vec![combat_npc(4, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)];
        dart_worn_only_field.local_in_combat = true;
        dart_worn_only_field.local_target_npc = Some(4);
        assert!(
            !witness(
                dart_case,
                &dart_baseline,
                [&dart_worn_only, &dart_worn_only_field]
            )
            .cycles
            .combat_dart_branch_cycle
            .qualified(),
            "worn-only with untouched open bank must not prove withdrawal"
        );

        let mut dart_closed_bank_worn = dart_baseline.clone();
        dart_closed_bank_worn.tile = Some(MOSS_GIANT_SAFESPOT);
        dart_closed_bank_worn.bank_open = false;
        dart_closed_bank_worn.bank_loaded = false;
        dart_closed_bank_worn.bank_ids.clear();
        dart_closed_bank_worn
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY);
        let mut dart_closed_field = dart_closed_bank_worn.clone();
        dart_closed_field
            .equipment_ids
            .insert(r289_item_id("bronze_dart"), MOSS_GIANT_DART_SUPPLY - 1);
        dart_closed_field.xp.insert("ranged".into(), 12);
        dart_closed_field.npc_facts =
            vec![combat_npc(4, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)];
        dart_closed_field.local_in_combat = true;
        dart_closed_field.local_target_npc = Some(4);
        assert!(
            !witness(
                dart_case,
                &dart_baseline,
                [&dart_closed_bank_worn, &dart_closed_field]
            )
            .cycles
            .combat_dart_branch_cycle
            .withdrawn,
            "closed-bank absent snapshot must not count as bank withdraw"
        );

        let mut no_travel = dart_field.clone();
        no_travel.tile = Some(MOSS_GIANT_BANK);
        assert!(witness(dart_case, &dart_baseline, [&dart_pack, &no_travel])
            .qualify()
            .is_err());
        let mut wrong_ammo_live = dart_field.clone();
        wrong_ammo_live
            .item_ids
            .insert(r289_item_id("rune_arrow"), 1);
        assert!(witness(
            dart_case,
            &dart_baseline,
            [&dart_pack, &dart_worn, &wrong_ammo_live]
        )
        .qualify()
        .is_err());

        let mage_case = CoreCase::GreenDragonMagePrepared;
        let mage_baseline = branch_obs(
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lobster"), GREEN_DRAGON_FOOD),
                (r289_item_id("mindrune"), AUTO_FIGHTER_MAGE_CASTS),
                (r289_item_id("airrune"), AUTO_FIGHTER_MAGE_AIR_RUNES),
            ],
            &[
                (r289_item_id("staff_of_fire"), 1),
                (r289_item_id("antidragonbreathshield"), 1),
            ],
            &[("magic", 100)],
            &[
                ("magic", REMAINING_COMBAT_PREPARED_LEVEL),
                ("defence", REMAINING_COMBAT_PREPARED_LEVEL),
                ("hitpoints", REMAINING_COMBAT_PREPARED_LEVEL),
            ],
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(mage_case, &mage_baseline).unwrap();
        let mut armoured = mage_baseline.clone();
        armoured
            .equipment_ids
            .insert(r289_item_id("rune_chainbody"), 1);
        assert!(
            validate_case_baseline(mage_case, &armoured).is_err(),
            "mage prepared must refuse rune armour"
        );
        let mut short_mind = mage_baseline.clone();
        short_mind.item_ids.insert(r289_item_id("mindrune"), 149);
        assert!(validate_case_baseline(mage_case, &short_mind).is_err());

        let mage_spec = combat_spec(mage_case).unwrap();
        let mut mage_hit = mage_baseline.clone();
        mage_hit.item_ids.insert(r289_item_id("mindrune"), 149);
        mage_hit.item_ids.insert(r289_item_id("airrune"), 298);
        mage_hit.xp.insert("magic".into(), 106);
        mage_hit.varps.insert(AUTOCAST_MAGIC_VARP, 3);
        mage_hit.npc_facts = vec![combat_npc(8, "Green dragon", 80, true, GREEN_DRAGON_FIELD)];
        mage_hit.local_in_combat = true;
        mage_hit.local_target_npc = Some(8);
        let mage_ok = witness(mage_case, &mage_baseline, [&mage_hit]);
        assert!(qualified_mage_branch(
            &mage_ok.cycles.combat_core_cycle,
            mage_spec
        ));
        assert!(
            !mage_ok.cycles.combat_core_cycle.qualified(mage_spec),
            "mage branch must not claim generic 2/1/further_work"
        );
        assert!(mage_ok.qualify().is_ok());
        let mut no_shield = mage_hit.clone();
        no_shield
            .equipment_ids
            .remove(&r289_item_id("antidragonbreathshield"));
        assert!(witness(mage_case, &mage_baseline, [&no_shield])
            .qualify()
            .is_err());

        let mage_precombat = mage_baseline.clone();
        let mut mage_cast_bare = mage_hit.clone();
        mage_cast_bare
            .equipment_ids
            .remove(&r289_item_id("antidragonbreathshield"));
        let mixed_shield = witness(
            mage_case,
            &mage_baseline,
            [&mage_precombat, &mage_cast_bare],
        );
        assert!(
            mixed_shield.cycles.combat_core_cycle.shield_worn,
            "sticky shield_worn preserves accepted full-kill semantics"
        );
        assert!(
            !qualified_mage_branch(&mixed_shield.cycles.combat_core_cycle, mage_spec),
            "precombat worn then missing during cast must not qualify mage branch"
        );
        assert!(mixed_shield.qualify().is_err());

        let mage_re_shield = mage_hit.clone();
        assert!(
            witness(
                mage_case,
                &mage_baseline,
                [&mage_cast_bare, &mage_re_shield],
            )
            .qualify()
            .is_err(),
            "missing then re-equipped must not satisfy shield continuity"
        );

        let continuous = witness(mage_case, &mage_baseline, [&mage_precombat, &mage_hit]);
        assert!(qualified_mage_branch(
            &continuous.cycles.combat_core_cycle,
            mage_spec
        ));
        assert!(continuous.qualify().is_ok());

        let camelot_case = CoreCase::FireGiantCamelotPrepared;
        let camelot_baseline = branch_obs(
            FIRE_GIANT_ROOM,
            &[
                (
                    r289_item_id("lobster"),
                    FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD,
                ),
                (r289_item_id("rope"), 1),
                (r289_item_id("airrune"), CAMELOT_AIR_CARRY),
                (r289_item_id("lawrune"), CAMELOT_LAW_CARRY),
            ],
            &[
                (r289_item_id("rune_scimitar"), 1),
                (r289_item_id("rune_chainbody"), 1),
                (r289_item_id("rune_platelegs"), 1),
                (r289_item_id("rune_full_helm"), 1),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
            ],
            &[("strength", 0), ("magic", 0)],
            &[
                ("attack", BANK_PRESSURE_PREPARED_LEVEL),
                ("strength", BANK_PRESSURE_PREPARED_LEVEL),
                ("defence", BANK_PRESSURE_PREPARED_LEVEL),
                ("hitpoints", BANK_PRESSURE_PREPARED_LEVEL),
                ("magic", CAMELOT_TELE_MAGIC),
            ],
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(camelot_case, &camelot_baseline).unwrap();
        let mut seeded_bones = camelot_baseline.clone();
        seeded_bones.item_ids.insert(r289_item_id("big_bones"), 1);
        assert!(validate_case_baseline(camelot_case, &seeded_bones).is_err());
        let mut no_magic = camelot_baseline.clone();
        no_magic.levels.insert("magic".into(), 1);
        no_magic.effective_levels.insert("magic".into(), 1);
        assert!(validate_case_baseline(camelot_case, &no_magic).is_err());
        let mut packed_amulet = camelot_baseline;
        packed_amulet
            .equipment_ids
            .remove(&r289_item_id("glarials_amulet_waterfall_quest"));
        packed_amulet
            .item_ids
            .insert(r289_item_id("glarials_amulet_waterfall_quest"), 1);
        assert!(
            validate_case_baseline(camelot_case, &packed_amulet).is_err(),
            "Camelot restock slot math needs the amulet worn"
        );
    }

    #[test]
    fn default_green_loot_requires_both_earned_drops_not_bones_or_hide() {
        if !api::test_support::game_data_available() {
            return;
        }
        let or_spec = combat_spec(CoreCase::GreenDragonBankPrepared).unwrap();
        let and_spec = combat_spec(CoreCase::GreenDragonBankDefaultPrepared).unwrap();
        assert_eq!(or_spec.loot, CombatLoot::DragonBonesOrHide);
        assert_eq!(and_spec.loot, CombatLoot::DragonBonesAndHide);

        let baseline = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_BANK_PREPARED_FOOD)],
            &[
                (r289_item_id("rune_scimitar"), 1),
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("rune_chainbody"), 1),
                (r289_item_id("rune_platelegs"), 1),
                (r289_item_id("rune_full_helm"), 1),
            ],
            &[("strength", 0)],
            &[
                ("attack", 99),
                ("strength", 99),
                ("defence", 99),
                ("hitpoints", 99),
            ],
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        let mut bones_only = baseline.clone();
        bones_only.item_ids.insert(r289_item_id("dragon_bones"), 1);
        let mut both = bones_only.clone();
        both.item_ids.insert(r289_item_id("dragonhide_green"), 1);

        let mut or_cycle = CombatCoreCycle::default();
        or_cycle.observe(or_spec, &baseline, &bones_only);
        assert!(
            or_cycle.looted,
            "accepted bank cell still qualifies on bones"
        );

        let mut and_bones = CombatCoreCycle::default();
        and_bones.observe(and_spec, &baseline, &bones_only);
        assert!(
            !and_bones.looted,
            "default-loot Green must not treat bones-only as the guaranteed pair"
        );

        let mut and_both = CombatCoreCycle::default();
        and_both.observe(and_spec, &baseline, &both);
        assert!(
            and_both.looted,
            "both earned drops satisfy the default pair"
        );
        assert_eq!(
            combat_loot_count(&bones_only, CombatLoot::DragonBonesAndHide),
            1
        );
        assert_eq!(combat_loot_count(&both, CombatLoot::DragonBonesAndHide), 2);
    }

    #[test]
    fn green_teleport_rejects_a_death_recovery_cycle() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragonTele;
        let spec = combat_spec(case).unwrap();
        let bank = combat_bank_spec(case).unwrap();
        let levels = [
            ("attack", 99),
            ("strength", 99),
            ("defence", 99),
            ("hitpoints", 99),
            ("magic", 25),
        ];
        let gear = [
            (r289_item_id("rune_chainbody"), 1),
            (r289_item_id("rune_platelegs"), 1),
            (r289_item_id("rune_full_helm"), 1),
            (r289_item_id("rune_scimitar"), 1),
            (r289_item_id("antidragonbreathshield"), 1),
        ];
        let baseline = branch_obs(
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lawrune"), 3),
                (r289_item_id("airrune"), 9),
                (r289_item_id("firerune"), 3),
            ],
            &gear,
            &[("strength", 0), ("magic", 0)],
            &levels,
            &[("hitpoints", 70)],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        let mut landed = baseline.clone();
        landed.tile = Some(VARROCK_TELE_LAND);
        landed.xp.insert("magic".into(), 35);
        let mut died = landed.clone();
        died.chat.push((1, "Oh dear you are dead!".into()));
        let mut deposited = died.clone();
        deposited.tile = Some(GREEN_DRAGON_BANK);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.bank_ids.insert(r289_item_id("lobster"), 40);
        let mut restocked = deposited.clone();
        restocked
            .item_ids
            .insert(r289_item_id("lobster"), GREEN_DRAGON_BANK_RESTOCK);
        restocked.bank_ids.insert(r289_item_id("lobster"), 20);
        let mut closed = restocked.clone();
        closed.bank_open = false;
        closed.bank_loaded = false;
        closed.bank_generation = 2;
        let mut returned = closed.clone();
        returned.tile = Some(GREEN_DRAGON_FIELD);
        let mut further = returned.clone();
        further.xp.insert("strength".into(), 1);

        let mut cycle = CombatBankCycle::default();
        for observation in [
            &landed, &died, &deposited, &restocked, &closed, &returned, &further,
        ] {
            cycle.observe(spec, bank, &baseline, observation);
        }
        assert!(
            !cycle.qualified(spec, bank),
            "death recovery must not qualify the prepared teleport cycle"
        );
    }

    #[test]
    fn prepared_fire_giant_keeps_strict_earned_trip_gates_and_exact_restock_space() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::FireGiantBankPrepared;
        let armour_and_weapon = [
            (r289_item_id("rune_chainbody"), 1),
            (r289_item_id("rune_platelegs"), 1),
            (r289_item_id("rune_full_helm"), 1),
            (r289_item_id("rune_scimitar"), 1),
        ];
        let levels = [
            ("attack", BANK_PRESSURE_PREPARED_LEVEL),
            ("strength", BANK_PRESSURE_PREPARED_LEVEL),
            ("defence", BANK_PRESSURE_PREPARED_LEVEL),
            ("hitpoints", BANK_PRESSURE_PREPARED_LEVEL),
        ];
        let baseline = branch_obs(
            FIRE_GIANT_ROOM,
            &[
                (
                    r289_item_id("lobster"),
                    FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD,
                ),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
            ],
            &armour_and_weapon,
            &[("strength", 0)],
            &levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();

        let trace = |restock_count: i32| {
            let mut first = baseline.clone();
            first.npc_facts = vec![combat_npc(2, "Fire giant", 50, true, FIRE_GIANT_ROOM)];
            first.local_in_combat = true;
            first.local_target_npc = Some(2);

            let mut earned = baseline.clone();
            earned.item_ids.remove(&r289_item_id("lobster"));
            earned.item_ids.insert(r289_item_id("big_bones"), 1);
            earned.xp.insert("strength".into(), 10);
            earned.npc_facts = vec![
                combat_npc(2, "Fire giant", 0, false, FIRE_GIANT_ROOM),
                combat_npc(7, "Fire giant", 40, true, FIRE_GIANT_ROOM),
            ];
            earned.local_in_combat = true;
            earned.local_target_npc = Some(7);

            let mut continued = earned.clone();
            continued.npc_facts = vec![combat_npc(7, "Fire giant", 35, true, FIRE_GIANT_ROOM)];

            let mut washed = continued.clone();
            washed.tile = Some(FIRE_GIANT_WASH);
            washed.npc_facts.clear();
            washed.local_in_combat = false;
            washed.local_target_npc = None;

            let mut deposited = washed.clone();
            deposited.tile = Some(FIRE_GIANT_BANK);
            deposited.item_ids.remove(&r289_item_id("big_bones"));
            deposited.bank_ids.insert(r289_item_id("big_bones"), 1);
            deposited.bank_ids.insert(r289_item_id("lobster"), 50);
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;

            let mut restocked = deposited.clone();
            restocked
                .item_ids
                .insert(r289_item_id("lobster"), restock_count);
            restocked
                .bank_ids
                .insert(r289_item_id("lobster"), 50 - restock_count);

            let mut closed = restocked.clone();
            closed.bank_open = false;
            closed.bank_loaded = false;
            closed.bank_generation = 2;

            let mut returned = closed.clone();
            returned.tile = Some(FIRE_GIANT_ROOM);

            let mut fresh_xp = returned.clone();
            fresh_xp.xp.insert("strength".into(), 20);
            fresh_xp.npc_facts = vec![combat_npc(9, "Fire giant", 40, true, FIRE_GIANT_ROOM)];
            fresh_xp.local_in_combat = true;
            fresh_xp.local_target_npc = Some(9);

            witness(
                case,
                &baseline,
                [
                    &first, &earned, &continued, &washed, &deposited, &restocked, &closed,
                    &returned, &fresh_xp,
                ],
            )
        };

        let exact = trace(FIRE_GIANT_BANK_PREPARED_RESTOCK);
        assert_eq!(FIRE_GIANT_BANK_PREPARED_RESTOCK + 1 + 1, 27);
        assert_eq!(exact.cycles.combat_bank_cycle.combat.defeats, 1);
        assert!(exact.cycles.combat_bank_cycle.combat.looted);
        assert!(exact.cycles.combat_bank_cycle.banked.is_some());
        assert!(exact.cycles.combat_bank_cycle.restocked);
        assert!(exact.cycles.combat_bank_cycle.closed);
        assert!(exact.cycles.combat_bank_cycle.returned);
        assert!(exact.cycles.combat_bank_cycle.further);
        assert!(exact.qualify().is_ok());

        let short = trace(FIRE_GIANT_BANK_PREPARED_RESTOCK - 1);
        assert!(!short.cycles.combat_bank_cycle.restocked);
        assert!(short.qualify().is_err());
    }

    #[test]
    fn prepared_fire_giant_camelot_accepts_exact_24_restock_and_rejects_incomplete_return() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::FireGiantCamelotPrepared;
        let bank = combat_bank_spec(case).unwrap();
        assert_eq!(
            bank.restock_count,
            Some(FIRE_GIANT_CAMELOT_PREPARED_RESTOCK)
        );
        assert_eq!(
            combat_bank_spec(CoreCase::FireGiantBankPrepared)
                .unwrap()
                .restock_count,
            Some(FIRE_GIANT_BANK_PREPARED_RESTOCK)
        );

        let armour_and_weapon = [
            (r289_item_id("rune_chainbody"), 1),
            (r289_item_id("rune_platelegs"), 1),
            (r289_item_id("rune_full_helm"), 1),
            (r289_item_id("rune_scimitar"), 1),
            (r289_item_id("glarials_amulet_waterfall_quest"), 1),
        ];
        let levels = [
            ("attack", BANK_PRESSURE_PREPARED_LEVEL),
            ("strength", BANK_PRESSURE_PREPARED_LEVEL),
            ("defence", BANK_PRESSURE_PREPARED_LEVEL),
            ("hitpoints", BANK_PRESSURE_PREPARED_LEVEL),
            ("magic", CAMELOT_TELE_MAGIC),
        ];
        let baseline = branch_obs(
            FIRE_GIANT_ROOM,
            &[
                (
                    r289_item_id("lobster"),
                    FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD,
                ),
                (r289_item_id("rope"), 1),
                (r289_item_id("airrune"), CAMELOT_AIR_CARRY),
                (r289_item_id("lawrune"), CAMELOT_LAW_CARRY),
            ],
            &armour_and_weapon,
            &[("strength", 0), ("magic", 0)],
            &levels,
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();

        let trace = |restock_count: i32| {
            let mut first = baseline.clone();
            first.npc_facts = vec![combat_npc(2, "Fire giant", 50, true, FIRE_GIANT_ROOM)];
            first.local_in_combat = true;
            first.local_target_npc = Some(2);

            let mut earned = baseline.clone();
            earned.item_ids.remove(&r289_item_id("lobster"));
            earned.item_ids.insert(r289_item_id("big_bones"), 1);
            earned.xp.insert("strength".into(), 10);
            earned.npc_facts = vec![
                combat_npc(2, "Fire giant", 0, false, FIRE_GIANT_ROOM),
                combat_npc(7, "Fire giant", 40, true, FIRE_GIANT_ROOM),
            ];
            earned.local_in_combat = true;
            earned.local_target_npc = Some(7);

            let mut continued = earned.clone();
            continued.npc_facts = vec![combat_npc(7, "Fire giant", 35, true, FIRE_GIANT_ROOM)];

            let mut landed = continued.clone();
            landed.tile = Some(CAMELOT_TELE_LAND);
            landed.xp.insert("magic".into(), 1);
            landed.npc_facts.clear();
            landed.local_in_combat = false;
            landed.local_target_npc = None;

            let mut deposited = landed.clone();
            deposited.tile = Some(SEERS_BANK);
            deposited.item_ids.remove(&r289_item_id("big_bones"));
            deposited.bank_ids.insert(r289_item_id("big_bones"), 1);
            deposited.bank_ids.insert(r289_item_id("lobster"), 50);
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;

            let mut restocked = deposited.clone();
            restocked
                .item_ids
                .insert(r289_item_id("lobster"), restock_count);
            restocked
                .bank_ids
                .insert(r289_item_id("lobster"), 50 - restock_count);

            let mut closed = restocked.clone();
            closed.bank_open = false;
            closed.bank_loaded = false;
            closed.bank_generation = 2;

            let mut returned = closed.clone();
            returned.tile = Some(FIRE_GIANT_ROOM);

            let mut fresh_xp = returned.clone();
            fresh_xp.xp.insert("strength".into(), 20);
            fresh_xp.npc_facts = vec![combat_npc(9, "Fire giant", 40, true, FIRE_GIANT_ROOM)];
            fresh_xp.local_in_combat = true;
            fresh_xp.local_target_npc = Some(9);

            witness(
                case,
                &baseline,
                [
                    &first, &earned, &continued, &landed, &deposited, &restocked, &closed,
                    &returned, &fresh_xp,
                ],
            )
        };

        let exact = trace(FIRE_GIANT_CAMELOT_PREPARED_RESTOCK);
        assert_eq!(FIRE_GIANT_CAMELOT_PREPARED_RESTOCK + 1 + 1 + 1, 27);
        assert!(exact.cycles.combat_bank_cycle.via_seen);
        assert!(exact.cycles.combat_bank_cycle.via_magic);
        assert!(exact.cycles.combat_bank_cycle.restocked);
        assert!(exact.cycles.combat_bank_cycle.returned);
        assert!(exact.cycles.combat_bank_cycle.further);
        assert!(exact.qualify().is_ok());

        let barrel_food = trace(FIRE_GIANT_BANK_PREPARED_RESTOCK);
        assert!(
            !barrel_food.cycles.combat_bank_cycle.restocked,
            "25-food restock must not satisfy the Camelot 24 observer line"
        );
        assert!(barrel_food.qualify().is_err());

        let bank_only_closed = {
            let mut first = baseline.clone();
            first.npc_facts = vec![combat_npc(2, "Fire giant", 50, true, FIRE_GIANT_ROOM)];
            first.local_in_combat = true;
            first.local_target_npc = Some(2);
            let mut earned = baseline.clone();
            earned.item_ids.remove(&r289_item_id("lobster"));
            earned.item_ids.insert(r289_item_id("big_bones"), 1);
            earned.xp.insert("strength".into(), 10);
            earned.npc_facts = vec![
                combat_npc(2, "Fire giant", 0, false, FIRE_GIANT_ROOM),
                combat_npc(7, "Fire giant", 40, true, FIRE_GIANT_ROOM),
            ];
            earned.local_in_combat = true;
            earned.local_target_npc = Some(7);
            let mut continued = earned.clone();
            continued.npc_facts = vec![combat_npc(7, "Fire giant", 35, true, FIRE_GIANT_ROOM)];
            let mut landed = continued.clone();
            landed.tile = Some(CAMELOT_TELE_LAND);
            landed.xp.insert("magic".into(), 1);
            landed.npc_facts.clear();
            landed.local_in_combat = false;
            landed.local_target_npc = None;
            let mut deposited = landed.clone();
            deposited.tile = Some(SEERS_BANK);
            deposited.item_ids.remove(&r289_item_id("big_bones"));
            deposited.bank_ids.insert(r289_item_id("big_bones"), 1);
            deposited.bank_ids.insert(r289_item_id("lobster"), 50);
            deposited.bank_open = true;
            deposited.bank_loaded = true;
            deposited.bank_generation = 1;
            let mut restocked = deposited.clone();
            restocked
                .item_ids
                .insert(r289_item_id("lobster"), FIRE_GIANT_CAMELOT_PREPARED_RESTOCK);
            restocked.bank_ids.insert(
                r289_item_id("lobster"),
                50 - FIRE_GIANT_CAMELOT_PREPARED_RESTOCK,
            );
            let mut closed = restocked.clone();
            closed.bank_open = false;
            closed.bank_loaded = false;
            closed.bank_generation = 2;
            witness(
                case,
                &baseline,
                [
                    &first, &earned, &continued, &landed, &deposited, &restocked, &closed,
                ],
            )
        };
        assert!(bank_only_closed.cycles.combat_bank_cycle.restocked);
        assert!(bank_only_closed.cycles.combat_bank_cycle.closed);
        assert!(!bank_only_closed.cycles.combat_bank_cycle.returned);
        assert!(!bank_only_closed.cycles.combat_bank_cycle.further);
        assert!(bank_only_closed.qualify().is_err());
    }

    fn combat_npc(
        index: usize,
        name: &str,
        health: i32,
        in_combat: bool,
        tile: (i32, i32, i32),
    ) -> BoundedNpc {
        BoundedNpc {
            index,
            name: Some(name.into()),
            health,
            total_health: 60,
            animation: if in_combat { 422 } else { 0 },
            in_combat,
            targeting_local: in_combat,
            tile,
            distance: 1,
        }
    }

    fn combat_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        xp: &[(&str, i32)],
        levels: &[(&str, i32)],
        npcs: &[BoundedNpc],
        local_in_combat: bool,
        local_target_npc: Option<usize>,
    ) -> Observation {
        let mut observation = resource_obs(
            tile,
            item_ids,
            &[],
            &[(r289_item_id("adamant_scimitar"), 1)],
            xp,
            levels,
        );
        observation.npc_facts = npcs.to_vec();
        observation.local_in_combat = local_in_combat;
        observation.local_target_npc = local_target_npc;
        observation.local_health = 40;
        observation
    }

    fn auto_fighter_spec() -> CombatSpec {
        combat_spec(CoreCase::AutoFighter).expect("auto fighter combat spec")
    }

    fn auto_fighter_mage_obs(
        item_ids: &[(i32, i32)],
        xp: &[(&str, i32)],
        npcs: &[BoundedNpc],
        local_in_combat: bool,
        local_target_npc: Option<usize>,
        autocast_varp: i32,
    ) -> Observation {
        let mut observation = combat_obs(
            ARDY_THIEVER_STAND,
            item_ids,
            xp,
            &[("magic", 13), ("hitpoints", 40)],
            npcs,
            local_in_combat,
            local_target_npc,
        );
        observation.equipment_ids.clear();
        observation
            .equipment_ids
            .insert(r289_item_id("staff_of_fire"), 1);
        observation.varps.insert(AUTOCAST_MAGIC_VARP, autocast_varp);
        observation
    }

    #[test]
    fn auto_fighter_mage_requires_armed_rune_casts_on_selected_guard_lives() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::parse("auto_fighter_mage").expect("mage case registered");
        assert_eq!(case.scenario_name(), "auto_fighter_mage");
        assert_eq!(case.card_name(), "AutoFighter");

        let baseline = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 150),
                (r289_item_id("airrune"), 300),
            ],
            &[("magic", 100)],
            &[],
            false,
            None,
            0,
        );
        validate_case_baseline(case, &baseline).unwrap();

        let first = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 149),
                (r289_item_id("airrune"), 298),
            ],
            &[("magic", 106)],
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
            3,
        );
        let death_and_respawn = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 148),
                (r289_item_id("airrune"), 296),
            ],
            &[("magic", 112)],
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
            3,
        );
        assert!(witness(
            case,
            &baseline,
            [&first, &death_and_respawn, &death_and_respawn]
        )
        .qualify()
        .is_ok());

        let mut missing_staff = baseline.clone();
        missing_staff.equipment_ids.clear();
        assert!(validate_case_baseline(case, &missing_staff).is_err());
        let mut wrong_staff = baseline.clone();
        wrong_staff.equipment_ids.clear();
        wrong_staff.equipment_ids.insert(1381, 1);
        assert!(validate_case_baseline(case, &wrong_staff).is_err());
        let mut staff_only_in_inventory = baseline.clone();
        staff_only_in_inventory.equipment_ids.clear();
        staff_only_in_inventory
            .item_ids
            .insert(r289_item_id("staff_of_fire"), 1);
        assert!(validate_case_baseline(case, &staff_only_in_inventory).is_err());
        let mut short_runes = baseline.clone();
        short_runes.item_ids.insert(r289_item_id("mindrune"), 149);
        assert!(validate_case_baseline(case, &short_runes).is_err());
        let mut surplus_runes = baseline.clone();
        surplus_runes.item_ids.insert(r289_item_id("mindrune"), 151);
        assert!(validate_case_baseline(case, &surplus_runes).is_err());
        let mut short_air_runes = baseline.clone();
        short_air_runes
            .item_ids
            .insert(r289_item_id("airrune"), 298);
        assert!(validate_case_baseline(case, &short_air_runes).is_err());

        let selected_only = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 150),
                (r289_item_id("airrune"), 300),
            ],
            &[("magic", 100)],
            &[],
            false,
            None,
            2,
        );
        assert!(witness(case, &baseline, [&selected_only])
            .qualify()
            .is_err());

        let selected_not_armed = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (r289_item_id("mindrune"), 149),
                (r289_item_id("airrune"), 298),
            ],
            &[("magic", 106)],
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
            2,
        );
        let selected_not_armed_death = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (r289_item_id("mindrune"), 148),
                (r289_item_id("airrune"), 296),
            ],
            &[("magic", 112)],
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
            2,
        );
        assert!(witness(
            case,
            &baseline,
            [
                &selected_not_armed,
                &selected_not_armed_death,
                &selected_not_armed_death,
            ]
        )
        .qualify()
        .is_err());

        let direct_staff_melee = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 150),
                (r289_item_id("airrune"), 300),
            ],
            &[("magic", 100), ("strength", 108)],
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
            3,
        );
        let direct_staff_death = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 150),
                (r289_item_id("airrune"), 300),
            ],
            &[("magic", 100), ("strength", 112)],
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
            3,
        );
        assert!(witness(
            case,
            &baseline,
            [
                &direct_staff_melee,
                &direct_staff_death,
                &direct_staff_death
            ]
        )
        .qualify()
        .is_err());

        let unchanged_xp = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 149),
                (r289_item_id("airrune"), 298),
            ],
            &[("magic", 100)],
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
            3,
        );
        let unchanged_xp_death = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 148),
                (r289_item_id("airrune"), 296),
            ],
            &[("magic", 100)],
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
            3,
        );
        assert!(witness(
            case,
            &baseline,
            [&unchanged_xp, &unchanged_xp_death, &unchanged_xp_death]
        )
        .qualify()
        .is_err());

        let missing_rune_use = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 150),
                (r289_item_id("airrune"), 298),
            ],
            &[("magic", 106)],
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
            3,
        );
        let missing_rune_death = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 150),
                (r289_item_id("airrune"), 296),
            ],
            &[("magic", 112)],
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
            3,
        );
        assert!(witness(
            case,
            &baseline,
            [&missing_rune_use, &missing_rune_death, &missing_rune_death]
        )
        .qualify()
        .is_err());

        let wrong_target = auto_fighter_mage_obs(
            &[
                (r289_item_id("trout"), 8),
                (558, 149),
                (r289_item_id("airrune"), 298),
            ],
            &[("magic", 106)],
            &[combat_npc(5, "Knight", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
            3,
        );
        assert!(witness(case, &baseline, [&wrong_target]).qualify().is_err());
        assert!(witness(case, &baseline, [&first, &death_and_respawn])
            .qualify()
            .is_err());
    }

    #[test]
    fn combat_observer_does_not_turn_unknown_zero_health_into_a_sticky_death() {
        if !api::test_support::game_data_available() {
            return;
        }
        let baseline = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[],
            false,
            None,
        );
        let mut unknown = combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND);
        unknown.total_health = 0;
        let unknown = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[unknown],
            false,
            None,
        );
        let selected = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 84)],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
        );

        let mut cycle = CombatCoreCycle::default();
        cycle.observe(auto_fighter_spec(), &baseline, &unknown);
        cycle.observe(auto_fighter_spec(), &baseline, &selected);
        cycle.observe(auto_fighter_spec(), &baseline, &selected);

        assert_eq!(cycle.engagements, 1);
        assert_eq!(cycle.defeats, 0);
        assert!(!cycle.last.get(&5).expect("tracked guard").defeated);
    }

    #[test]
    fn combat_observer_does_not_count_disappearance_reappearance_as_a_new_life() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [("attack", 40), ("strength", 40), ("hitpoints", 40)];
        let baseline = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &levels,
            &[],
            false,
            None,
        );
        let selected = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 84)],
            &levels,
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
        );
        let missing = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 84)],
            &levels,
            &[],
            false,
            None,
        );

        let mut cycle = CombatCoreCycle::default();
        for observation in [&selected, &missing, &selected] {
            cycle.observe(auto_fighter_spec(), &baseline, observation);
        }

        assert_eq!(cycle.engagements, 1);
        assert_eq!(cycle.defeats, 0);
    }

    #[test]
    fn combat_observer_rejects_other_actors_combat_and_stale_global_loot() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [("attack", 40), ("strength", 40), ("hitpoints", 40)];
        let baseline = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 100)],
            &levels,
            &[],
            false,
            None,
        );
        let mut other_actor_npc = combat_npc(4, "Moss giant", 50, true, MOSS_GIANT_SAFESPOT);
        other_actor_npc.targeting_local = false;
        let other_actor = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 100)],
            &levels,
            &[other_actor_npc],
            false,
            None,
        );
        let selected = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 104)],
            &levels,
            &[combat_npc(4, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)],
            true,
            Some(4),
        );
        let stale_loot = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[
                (r289_item_id("lobster"), MOSS_GIANT_FOOD),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 104)],
            &levels,
            &[],
            false,
            None,
        );
        let spec = combat_spec(CoreCase::MossGiant).expect("moss giant combat spec");

        let mut cycle = CombatCoreCycle::default();
        cycle.observe(spec, &baseline, &other_actor);
        assert_eq!(cycle.engagements, 0);
        cycle.observe(spec, &baseline, &selected);
        cycle.observe(spec, &baseline, &stale_loot);
        assert_eq!(cycle.defeats, 0);
    }

    #[test]
    fn combat_observer_requires_a_fresh_matching_drop_for_disappearance() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [("attack", 40), ("strength", 40), ("hitpoints", 40)];
        let baseline = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 100)],
            &levels,
            &[],
            false,
            None,
        );
        let selected = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 104)],
            &levels,
            &[combat_npc(4, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)],
            true,
            Some(4),
        );
        let drop = BoundedGround {
            id: r289_item_id("big_bones"),
            count: 1,
            tile: MOSS_GIANT_SAFESPOT,
            distance: 1,
        };
        let mut stale_drop = selected.clone();
        stale_drop.ground_loot = vec![drop.clone()];
        let mut missing = selected.clone();
        missing.npc_facts.clear();
        missing.local_in_combat = false;
        missing.local_target_npc = None;
        missing.ground_loot = vec![drop];
        let spec = combat_spec(CoreCase::MossGiant).expect("moss giant combat spec");

        let mut cycle = CombatCoreCycle::default();
        for observation in [&selected, &stale_drop, &missing] {
            cycle.observe(spec, &baseline, observation);
        }

        assert_eq!(cycle.defeats, 0);

        let mut fresh_cycle = CombatCoreCycle::default();
        fresh_cycle.observe(spec, &baseline, &selected);
        fresh_cycle.observe(spec, &baseline, &missing);
        assert_eq!(fresh_cycle.defeats, 1);
    }

    #[test]
    fn combat_observer_clears_death_on_respawn_and_needs_a_later_work_frame() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [("attack", 40), ("strength", 40), ("hitpoints", 40)];
        let baseline = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &levels,
            &[],
            false,
            None,
        );
        let first = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 84)],
            &levels,
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
        );
        let death = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 88)],
            &levels,
            &[combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND)],
            false,
            None,
        );
        let respawn = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 88)],
            &levels,
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
        );
        let spec = auto_fighter_spec();

        assert!(
            witness(CoreCase::AutoFighter, &baseline, [&first, &death, &respawn])
                .qualify()
                .is_err()
        );
        assert!(witness(
            CoreCase::AutoFighter,
            &baseline,
            [&first, &death, &respawn, &respawn]
        )
        .qualify()
        .is_ok());

        let mut cycle = CombatCoreCycle::default();
        for observation in [&first, &death, &respawn, &respawn] {
            cycle.observe(spec, &baseline, observation);
        }
        assert_eq!(cycle.engagements, 2);
        assert_eq!(cycle.defeats, 1);
        assert!(cycle.further_work);
        assert!(!cycle.last.get(&5).expect("respawned guard").defeated);
    }

    /// ArdyFighter 289/core866 receipt sequence: engage → defeat → same index still
    /// selected at health 0. Corpse frames must not open a second engagement or
    /// mark further_work; only a later living target (or positive-health respawn)
    /// can.
    #[test]
    fn combat_observer_rejects_corpse_frames_as_further_work_on_same_defeated_target() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [("attack", 40), ("strength", 40), ("hitpoints", 40)];
        let baseline = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &levels,
            &[],
            false,
            None,
        );
        let first = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 84)],
            &levels,
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
        );
        // Death frame may still carry local target / combat flags on the corpse.
        let mut corpse_npc = combat_npc(5, "Guard", 0, true, ARDY_THIEVER_STAND);
        corpse_npc.animation = 401;
        let death = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 88)],
            &levels,
            &[corpse_npc.clone()],
            true,
            Some(5),
        );
        let corpse_still_selected = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 88)],
            &levels,
            &[corpse_npc],
            true,
            Some(5),
        );
        let spec = auto_fighter_spec();

        let mut cycle = CombatCoreCycle::default();
        for observation in [
            &first,
            &death,
            &corpse_still_selected,
            &corpse_still_selected,
        ] {
            cycle.observe(spec, &baseline, observation);
        }
        assert_eq!(cycle.engagements, 1);
        assert_eq!(cycle.defeats, 1);
        assert!(!cycle.further_work);
        assert!(cycle.last.get(&5).expect("defeated guard").defeated);
        assert!(witness(
            CoreCase::AutoFighter,
            &baseline,
            [
                &first,
                &death,
                &corpse_still_selected,
                &corpse_still_selected
            ]
        )
        .qualify()
        .is_err());

        // Genuine continued work: second living target after the defeat.
        let second_life = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 92)],
            &levels,
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
        );
        assert!(witness(
            CoreCase::AutoFighter,
            &baseline,
            [&first, &death, &second_life, &second_life]
        )
        .qualify()
        .is_ok());

        let mut positive = CombatCoreCycle::default();
        for observation in [&first, &death, &second_life, &second_life] {
            positive.observe(spec, &baseline, observation);
        }
        assert_eq!(positive.engagements, 2);
        assert_eq!(positive.defeats, 1);
        assert!(positive.further_work);
    }

    fn combat_witness_with_ground_drop(qualified: bool) -> CoreWitness {
        let levels = [("attack", 40), ("strength", 40), ("hitpoints", 40)];
        let chaos_base = combat_obs(
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 50)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::ChaosDruid, &chaos_base).unwrap();
        let mut chaos_first = combat_obs(
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 50)],
            &levels,
            &[combat_npc(1, "Chaos druid", 20, true, CHAOS_DRUID_FIELD)],
            true,
            Some(1),
        );
        let mut chaos_second = combat_obs(
            CHAOS_DRUID_FIELD,
            &[
                (r289_item_id("lobster"), CHAOS_DRUID_FOOD),
                (r289_item_id("unidentified_guam"), 1),
            ],
            &[("strength", 54)],
            &levels,
            &[
                combat_npc(1, "Chaos druid", 0, false, CHAOS_DRUID_FIELD),
                combat_npc(8, "Chaos druid", 18, true, CHAOS_DRUID_FIELD),
            ],
            true,
            Some(8),
        );
        let drop = BoundedGround {
            id: r289_item_id("unidentified_guam"),
            count: 2,
            tile: CHAOS_DRUID_FIELD,
            distance: 1,
        };
        chaos_first.ground_loot = vec![drop.clone()];
        chaos_second.ground_loot = vec![drop];
        witness(
            CoreCase::ChaosDruid,
            &chaos_base,
            if qualified {
                vec![&chaos_first, &chaos_second, &chaos_second]
            } else {
                vec![&chaos_first]
            },
        )
    }

    #[test]
    fn combat_success_receipt_preserves_nonempty_ground_counts() {
        if !api::test_support::game_data_available() {
            return;
        }
        let witness = combat_witness_with_ground_drop(true);
        let receipt = witness
            .qualify()
            .expect("qualified combat with ground drop");
        assert_eq!(
            receipt["combat_core_cycle"]["previous_ground"],
            json!([{
                "id": r289_item_id("unidentified_guam"), "x": CHAOS_DRUID_FIELD.0,
                "z": CHAOS_DRUID_FIELD.1, "level": CHAOS_DRUID_FIELD.2, "count": 2
            }])
        );
    }

    #[test]
    fn combat_failure_receipt_preserves_nonempty_ground_counts() {
        if !api::test_support::game_data_available() {
            return;
        }
        let witness = combat_witness_with_ground_drop(false);
        assert!(witness.qualify().is_err());
        let receipt = accumulated_core(Some(&witness));
        assert!(receipt["error"].as_str().unwrap().contains("incomplete"));
        assert_eq!(
            receipt["witness"]["combat_core_cycle"]["previous_ground"],
            json!([{
                "id": r289_item_id("unidentified_guam"), "x": CHAOS_DRUID_FIELD.0,
                "z": CHAOS_DRUID_FIELD.1, "level": CHAOS_DRUID_FIELD.2, "count": 2
            }])
        );
    }

    /// The RockCrab activation witness reads the dormant `Rocks` identity out
    /// of the bounded frame projection. The dormant rocks sit outside the
    /// combat window (no target, not in combat, parked far from the stand), so
    /// a producer that only kept the combat rows could never match
    /// Rocks -> crab. Drives the whole GameSnapshot -> Observation -> cycle
    /// path over a real client: the projection has to carry the dormant
    /// index/tile, the awake crab on it is the activation, and a separately
    /// spawned crab that was never a rock is not.
    #[test]
    fn rock_crab_activation_needs_the_projected_dormant_rock_not_a_bare_crab() {
        if !api::test_support::game_data_available() {
            return;
        }
        use client::client::{Client, ClientConfig, ClientNpc};
        use client::config::{Cache, NpcType};
        use client::dash3d::ClientPlayer;
        use client::io::ServerProt;
        use std::sync::Arc;

        const NPC_ROCKS: usize = 1;
        const NPC_ROCK_CRAB: usize = 2;
        const PLAYER_SLOT: i32 = 4;
        /// One build area holding both the scoped stand (2712,3707,0) and the
        /// field anchor (2704,3726,0).
        const BASE: (i32, i32) = (2688, 3680);

        let stand = (
            ROCK_CRAB_SAFE_STAND.0 - BASE.0,
            ROCK_CRAB_SAFE_STAND.1 - BASE.1,
        );
        // One published frame: a real client with the local player on the
        // stand and the given `(slot, type, world tile, face target)` NPCs.
        type NpcRow = (usize, usize, (i32, i32, i32), i32);
        let frame = |npcs: &[NpcRow]| {
            let mut client = Client::new(ClientConfig {
                host: "127.0.0.1".into(),
                port: 43594,
                cache_dir: "/tmp".into(),
                members: true,
                lowmem: false,
            });
            client.cache = Arc::new(Cache {
                npcs: vec![
                    NpcType {
                        id: 0,
                        ..Default::default()
                    },
                    NpcType {
                        id: NPC_ROCKS as i32,
                        name: "Rocks".into(),
                        ..Default::default()
                    },
                    NpcType {
                        id: NPC_ROCK_CRAB as i32,
                        name: "Rock Crab".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            });
            client.ingame = true;
            client.scene_state = 2;
            client.map_build_base_x = BASE.0;
            client.map_build_base_z = BASE.1;
            client.minusedlevel = 0;
            client.loop_cycle = 500;
            client.self_slot = PLAYER_SLOT;
            client.local_player = Some(ClientPlayer::at(stand.0, stand.1));
            for (row, (slot, type_id, tile, face)) in npcs.iter().enumerate() {
                let mut npc = ClientNpc {
                    r#type: Some(*type_id),
                    ..Default::default()
                };
                // The actor tile is un-scaled from these pixel coords.
                npc.entity.x = (tile.0 - BASE.0) * 128 + npc.entity.size * 64;
                npc.entity.z = (tile.1 - BASE.1) * 128 + npc.entity.size * 64;
                npc.entity.combat_cycle = client.loop_cycle + 10;
                npc.entity.health = 30;
                npc.entity.total_health = 30;
                npc.entity.face_entity = *face;
                client.npc[*slot] = Some(Box::new(npc));
                client.npc_ids[row] = *slot as i32;
            }
            client.npc_count = npcs.len() as i32;
            client.bump_gens(ServerProt::NPC_INFO);
            // One frame per tick: the local player's own update moves the
            // player family, which is what publishes `self_slot`.
            client.bump_gens(ServerProt::PLAYER_INFO);
            let mut snapshot = GameSnapshot::new();
            snapshot.rebuild(&client);
            snapshot
        };

        let names = ObjNames::default();
        let spec = combat_spec(CoreCase::RockCrab).expect("rock crab combat spec");

        // The scoped rock is 19 tiles from the stand: outside the combat
        // window, inside the supported field.
        let dormant =
            Observation::from_snapshot(&frame(&[(7, NPC_ROCKS, ROCK_CRAB_SPOT, -1)]), &names);
        assert!(dormant.dormant_rocks_seen, "{dormant:?}");
        let rock = dormant
            .npc_facts
            .iter()
            .find(|npc| npc.name.as_deref() == Some("Rocks"))
            .expect("the dormant field rock has to reach the frame projection");
        assert_eq!(rock.index, 7);
        assert_eq!(rock.tile, ROCK_CRAB_SPOT);
        assert_eq!(rock.distance, 19);

        // The rock wakes on its own slot and walks the stand's way: the
        // projection sees the crab, and the cycle already holds the rock's
        // identity from the earlier frame.
        let woke = Observation::from_snapshot(
            &frame(&[(
                7,
                NPC_ROCK_CRAB,
                (2713, 3707, 0),
                api::snapshot::PLAYER_FACE_BASE + PLAYER_SLOT,
            )]),
            &names,
        );
        let crab = woke
            .npc_facts
            .iter()
            .find(|npc| npc.index == 7)
            .expect("the awake crab is inside the combat window");
        assert!(crab.targeting_local, "{crab:?}");

        let mut cycle = CombatCoreCycle::default();
        cycle.observe(spec, &dormant, &dormant);
        assert!(!cycle.activated, "a dormant rock is not an activation");
        cycle.observe(spec, &dormant, &woke);
        assert!(cycle.activated, "{cycle:?}");

        // A crab that was never projected as a rock cannot qualify on its own,
        // even while it fights the local player.
        let stranger = Observation::from_snapshot(
            &frame(&[
                (7, NPC_ROCKS, ROCK_CRAB_SPOT, -1),
                (
                    9,
                    NPC_ROCK_CRAB,
                    (2713, 3708, 0),
                    api::snapshot::PLAYER_FACE_BASE + PLAYER_SLOT,
                ),
            ]),
            &names,
        );
        let mut stranger_cycle = CombatCoreCycle::default();
        stranger_cycle.observe(spec, &stranger, &stranger);
        assert!(!stranger_cycle.activated, "{stranger_cycle:?}");
    }

    #[test]
    fn combat_cores_require_two_engagements_verified_defeat_style_xp_and_exact_loot() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(
                combat_cores_require_two_engagements_verified_defeat_style_xp_and_exact_loot_checks,
            )
            .expect("spawn the combat core checks")
            .join()
            .expect("combat core checks");
    }

    fn combat_cores_require_two_engagements_verified_defeat_style_xp_and_exact_loot_checks() {
        let levels = [
            ("attack", COMBAT_ATTACK_LEVEL),
            ("strength", COMBAT_ATTACK_LEVEL),
            ("hitpoints", COMBAT_ATTACK_LEVEL),
        ];
        let moss_base = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 100), ("attack", 100)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::MossGiant, &moss_base).unwrap();

        let first = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 100), ("attack", 100)],
            &levels,
            &[combat_npc(4, "Moss giant", 50, true, MOSS_GIANT_SAFESPOT)],
            true,
            Some(4),
        );
        let second = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 104), ("attack", 100)],
            &levels,
            &[
                combat_npc(4, "Moss giant", 0, false, MOSS_GIANT_SAFESPOT),
                combat_npc(7, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT),
            ],
            true,
            Some(7),
        );
        let mut looted = second.clone();
        looted.item_ids.insert(r289_item_id("big_bones"), 1);
        looted.npc_facts = vec![combat_npc(7, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT)];
        assert!(
            witness(CoreCase::MossGiant, &moss_base, [&first, &second, &looted])
                .qualify()
                .is_ok()
        );

        assert!(witness(CoreCase::MossGiant, &moss_base, [&moss_base])
            .qualify()
            .is_err());
        assert!(witness(CoreCase::MossGiant, &moss_base, [&first])
            .qualify()
            .is_err());
        let xp_only = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 108), ("attack", 100)],
            &levels,
            &[],
            false,
            None,
        );
        assert!(witness(CoreCase::MossGiant, &moss_base, [&xp_only])
            .qualify()
            .is_err());
        let attack_only = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[
                (r289_item_id("lobster"), MOSS_GIANT_FOOD),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 100), ("attack", 108)],
            &levels,
            &[
                combat_npc(4, "Moss giant", 0, true, MOSS_GIANT_SAFESPOT),
                combat_npc(7, "Moss giant", 40, true, MOSS_GIANT_SAFESPOT),
            ],
            true,
            Some(4),
        );
        assert!(
            witness(CoreCase::MossGiant, &moss_base, [&first, &attack_only])
                .qualify()
                .is_err()
        );
        let despawn = combat_obs(
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_FOOD)],
            &[("strength", 104), ("attack", 100)],
            &levels,
            &[],
            false,
            None,
        );
        assert!(witness(CoreCase::MossGiant, &moss_base, [&first, &despawn])
            .qualify()
            .is_err());
        let mut noted = looted.clone();
        noted.item_ids.insert(r289_item_id("cert_big_bones"), 1);
        assert!(
            witness(CoreCase::MossGiant, &moss_base, [&first, &second, &noted])
                .qualify()
                .is_err()
        );
        let mut seeded = moss_base;
        seeded.item_ids.insert(r289_item_id("big_bones"), 1);
        assert!(validate_case_baseline(CoreCase::MossGiant, &seeded).is_err());

        let hill_base = combat_obs(
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[("strength", 100)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::HillGiant, &hill_base).unwrap();
        let mut hill_without_key = hill_base.clone();
        hill_without_key
            .item_ids
            .remove(&r289_item_id("edgevilledungeonkey"));
        assert!(validate_case_baseline(CoreCase::HillGiant, &hill_without_key).is_err());
        let hill_first = combat_obs(
            HILL_GIANT_PIT,
            &[(r289_item_id("trout"), HILL_GIANT_FOOD)],
            &[("strength", 100)],
            &levels,
            &[combat_npc(2, "Giant", 35, true, HILL_GIANT_PIT)],
            true,
            Some(2),
        );
        let hill_second = combat_obs(
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 110)],
            &levels,
            &[
                combat_npc(2, "Giant", 0, false, HILL_GIANT_PIT),
                combat_npc(3, "Giant", 20, true, HILL_GIANT_PIT),
            ],
            true,
            Some(3),
        );
        assert!(witness(
            CoreCase::HillGiant,
            &hill_base,
            [&hill_first, &hill_second, &hill_second]
        )
        .qualify()
        .is_ok());
        let alias = combat_obs(
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 110)],
            &levels,
            &[
                combat_npc(2, "Hill giant", 0, true, HILL_GIANT_PIT),
                combat_npc(3, "Hill giant", 20, true, HILL_GIANT_PIT),
            ],
            true,
            Some(2),
        );
        assert!(witness(CoreCase::HillGiant, &hill_base, [&alias])
            .qualify()
            .is_err());

        let chaos_base = combat_obs(
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 50)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::ChaosDruid, &chaos_base).unwrap();
        let chaos_first = combat_obs(
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 50)],
            &levels,
            &[combat_npc(1, "Chaos druid", 20, true, CHAOS_DRUID_FIELD)],
            true,
            Some(1),
        );
        let chaos_second = combat_obs(
            CHAOS_DRUID_FIELD,
            &[
                (r289_item_id("lobster"), CHAOS_DRUID_FOOD),
                (r289_item_id("unidentified_guam"), 1),
            ],
            &[("strength", 54)],
            &levels,
            &[
                combat_npc(1, "Chaos druid", 0, false, CHAOS_DRUID_FIELD),
                combat_npc(8, "Chaos druid", 18, true, CHAOS_DRUID_FIELD),
            ],
            true,
            Some(8),
        );
        assert!(witness(
            CoreCase::ChaosDruid,
            &chaos_base,
            [&chaos_first, &chaos_second, &chaos_second]
        )
        .qualify()
        .is_ok());
        let mut noted_herb = chaos_second;
        noted_herb
            .item_ids
            .insert(r289_item_id("cert_unidentified_guam"), 1);
        assert!(witness(
            CoreCase::ChaosDruid,
            &chaos_base,
            [&chaos_first, &noted_herb]
        )
        .qualify()
        .is_err());

        let auto_base = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::AutoFighter, &auto_base).unwrap();
        let auto_first = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 80)],
            &levels,
            &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
            true,
            Some(5),
        );
        let auto_second = combat_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[("strength", 88)],
            &levels,
            &[
                combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
            ],
            true,
            Some(9),
        );
        assert!(witness(
            CoreCase::AutoFighter,
            &auto_base,
            [&auto_first, &auto_second, &auto_second]
        )
        .qualify()
        .is_ok());

        let mut rock_base = combat_obs(
            ROCK_CRAB_SAFE_STAND,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[("strength", 40)],
            &levels,
            &[],
            false,
            None,
        );
        rock_base.dormant_rocks_seen = true;
        validate_case_baseline(CoreCase::RockCrab, &rock_base).unwrap();
        let mut awake_only = rock_base.clone();
        awake_only.dormant_rocks_seen = false;
        assert!(validate_case_baseline(CoreCase::RockCrab, &awake_only).is_err());
        let rocks = combat_obs(
            ROCK_CRAB_SPOT,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[("strength", 40)],
            &levels,
            &[combat_npc(3, "Rocks", 50, false, ROCK_CRAB_SPOT)],
            false,
            None,
        );
        let woke = combat_obs(
            ROCK_CRAB_SPOT,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[("strength", 40)],
            &levels,
            &[combat_npc(3, "Rock Crab", 50, true, ROCK_CRAB_SPOT)],
            true,
            Some(3),
        );
        let rock_second = combat_obs(
            ROCK_CRAB_SPOT,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[("strength", 48)],
            &levels,
            &[
                combat_npc(3, "Rock Crab", 0, false, ROCK_CRAB_SPOT),
                combat_npc(6, "Rock Crab", 40, true, ROCK_CRAB_SPOT),
            ],
            true,
            Some(6),
        );
        assert!(witness(
            CoreCase::RockCrab,
            &rock_base,
            [&rocks, &woke, &rock_second, &rock_second]
        )
        .qualify()
        .is_ok());
        assert!(
            witness(CoreCase::RockCrab, &rock_base, [&woke, &rock_second])
                .qualify()
                .is_err()
        );
        let crab_alias = combat_obs(
            ROCK_CRAB_SPOT,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[("strength", 48)],
            &levels,
            &[
                combat_npc(3, "Rock crab", 0, true, ROCK_CRAB_SPOT),
                combat_npc(6, "Rock crab", 40, true, ROCK_CRAB_SPOT),
            ],
            true,
            Some(3),
        );
        assert!(
            witness(CoreCase::RockCrab, &rock_base, [&rocks, &crab_alias])
                .qualify()
                .is_err()
        );

        let mut dragon_base = combat_obs(
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lobster"), GREEN_DRAGON_BASE_FOOD),
                (r289_item_id("antidragonbreathshield"), 1),
            ],
            &[("strength", 90)],
            &levels,
            &[],
            false,
            None,
        );
        dragon_base.equipment_ids.clear();
        dragon_base
            .equipment_ids
            .insert(r289_item_id("rune_scimitar"), 1);
        assert!(validate_case_baseline(CoreCase::GreenDragon, &dragon_base).is_err());
        let mut worn_start = dragon_base.clone();
        worn_start
            .item_ids
            .remove(&r289_item_id("antidragonbreathshield"));
        worn_start
            .equipment_ids
            .insert(r289_item_id("antidragonbreathshield"), 1);
        validate_case_baseline(CoreCase::GreenDragon, &worn_start).unwrap();
        let mut no_shield = dragon_base.clone();
        no_shield
            .item_ids
            .remove(&r289_item_id("antidragonbreathshield"));
        assert!(validate_case_baseline(CoreCase::GreenDragon, &no_shield).is_err());
        let mut worn_eq = dragon_base.equipment_ids.clone();
        worn_eq.insert(r289_item_id("antidragonbreathshield"), 1);
        let dragon_first = {
            let mut observation = combat_obs(
                GREEN_DRAGON_FIELD,
                &[(r289_item_id("lobster"), GREEN_DRAGON_BASE_FOOD)],
                &[("strength", 90)],
                &levels,
                &[combat_npc(2, "Green dragon", 80, true, GREEN_DRAGON_FIELD)],
                true,
                Some(2),
            );
            observation.equipment_ids = worn_eq.clone();
            observation
        };
        let dragon_second = {
            let mut observation = combat_obs(
                GREEN_DRAGON_FIELD,
                &[
                    (r289_item_id("lobster"), GREEN_DRAGON_BASE_FOOD),
                    (r289_item_id("dragon_bones"), 1),
                ],
                &[("strength", 110)],
                &levels,
                &[
                    combat_npc(2, "Green dragon", 0, false, GREEN_DRAGON_FIELD),
                    combat_npc(4, "Green dragon", 70, true, GREEN_DRAGON_FIELD),
                ],
                true,
                Some(4),
            );
            observation.equipment_ids = worn_eq.clone();
            observation
        };
        assert!(witness(
            CoreCase::GreenDragon,
            &worn_start,
            [&dragon_first, &dragon_second, &dragon_second]
        )
        .qualify()
        .is_ok());
        let mut hide_ok = dragon_second.clone();
        hide_ok.item_ids.remove(&r289_item_id("dragon_bones"));
        hide_ok.item_ids.insert(r289_item_id("dragonhide_green"), 1);
        assert!(witness(
            CoreCase::GreenDragon,
            &worn_start,
            [&dragon_first, &hide_ok, &hide_ok]
        )
        .qualify()
        .is_ok());
        let mut wrong_hide = dragon_second.clone();
        wrong_hide
            .item_ids
            .insert(r289_item_id("dragonhide_black"), 1);
        assert!(witness(
            CoreCase::GreenDragon,
            &dragon_base,
            [&dragon_first, &wrong_hide]
        )
        .qualify()
        .is_err());
        let dragon_alias = {
            let mut observation = combat_obs(
                GREEN_DRAGON_FIELD,
                &[
                    (r289_item_id("lobster"), GREEN_DRAGON_BASE_FOOD),
                    (r289_item_id("dragon_bones"), 1),
                ],
                &[("strength", 110)],
                &levels,
                &[
                    combat_npc(2, "Green Dragon", 0, true, GREEN_DRAGON_FIELD),
                    combat_npc(4, "Green Dragon", 70, true, GREEN_DRAGON_FIELD),
                ],
                true,
                Some(2),
            );
            observation.equipment_ids = worn_eq.clone();
            observation
        };
        assert!(
            witness(CoreCase::GreenDragon, &dragon_base, [&dragon_alias])
                .qualify()
                .is_err()
        );
        let mut unworn = dragon_second;
        unworn
            .equipment_ids
            .remove(&r289_item_id("antidragonbreathshield"));
        unworn
            .item_ids
            .insert(r289_item_id("antidragonbreathshield"), 1);
        let mut unworn_first = dragon_first;
        unworn_first
            .equipment_ids
            .remove(&r289_item_id("antidragonbreathshield"));
        assert!(witness(
            CoreCase::GreenDragon,
            &dragon_base,
            [&unworn_first, &unworn]
        )
        .qualify()
        .is_err());

        let fire_base = combat_obs(
            FIRE_GIANT_ROOM,
            &[
                (r289_item_id("lobster"), FIRE_GIANT_FOOD),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
            ],
            &[("strength", 70)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::FireGiant, &fire_base).unwrap();
        let mut no_amulet = fire_base.clone();
        no_amulet
            .item_ids
            .remove(&r289_item_id("glarials_amulet_waterfall_quest"));
        assert!(validate_case_baseline(CoreCase::FireGiant, &no_amulet).is_err());
        let fire_first = combat_obs(
            FIRE_GIANT_ROOM,
            &[
                (r289_item_id("lobster"), FIRE_GIANT_FOOD),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
            ],
            &[("strength", 70)],
            &levels,
            &[combat_npc(8, "Fire giant", 90, true, FIRE_GIANT_ROOM)],
            true,
            Some(8),
        );
        let fire_second = combat_obs(
            FIRE_GIANT_ROOM,
            &[
                (r289_item_id("lobster"), FIRE_GIANT_FOOD),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 86)],
            &levels,
            &[
                combat_npc(8, "Fire giant", 0, false, FIRE_GIANT_ROOM),
                combat_npc(11, "Fire giant", 80, true, FIRE_GIANT_ROOM),
            ],
            true,
            Some(11),
        );
        assert!(witness(
            CoreCase::FireGiant,
            &fire_base,
            [&fire_first, &fire_second, &fire_second]
        )
        .qualify()
        .is_ok());
        let fire_alias = combat_obs(
            FIRE_GIANT_ROOM,
            &[
                (r289_item_id("lobster"), FIRE_GIANT_FOOD),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 86)],
            &levels,
            &[
                combat_npc(8, "Fire Giant", 0, true, FIRE_GIANT_ROOM),
                combat_npc(11, "Fire Giant", 80, true, FIRE_GIANT_ROOM),
            ],
            true,
            Some(8),
        );
        assert!(witness(CoreCase::FireGiant, &fire_base, [&fire_alias])
            .qualify()
            .is_err());

        let mut ardy_base = combat_obs(
            ARDY_THIEVER_STAND,
            &[],
            &[("strength", 60)],
            &levels,
            &[],
            false,
            None,
        );
        ardy_base.levels.insert("thieving".into(), 5);
        validate_case_baseline(CoreCase::ArdyFighter, &ardy_base).unwrap();
        let mut seeded_cake = ardy_base.clone();
        seeded_cake.item_ids.insert(r289_item_id("cake"), 1);
        assert!(validate_case_baseline(CoreCase::ArdyFighter, &seeded_cake).is_err());
        let stolen = {
            let mut observation = combat_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("cake"), 1)],
                &[("strength", 60)],
                &levels,
                &[],
                false,
                None,
            );
            observation.levels.insert("thieving".into(), 5);
            observation
        };
        let ardy_first = {
            let mut observation = combat_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("cake"), 1)],
                &[("strength", 60)],
                &levels,
                &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
                true,
                Some(5),
            );
            observation.levels.insert("thieving".into(), 5);
            observation
        };
        let ardy_second = {
            let mut observation = combat_obs(
                ARDY_THIEVER_STAND,
                &[(r289_item_id("cake"), 1)],
                &[("strength", 72)],
                &levels,
                &[
                    combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                    combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
                ],
                true,
                Some(9),
            );
            observation.levels.insert("thieving".into(), 5);
            observation
        };
        assert!(witness(
            CoreCase::ArdyFighter,
            &ardy_base,
            [&stolen, &ardy_first, &ardy_second, &ardy_second]
        )
        .qualify()
        .is_ok());
        let ardy_first_empty = {
            let mut observation = combat_obs(
                ARDY_THIEVER_STAND,
                &[],
                &[("strength", 60)],
                &levels,
                &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
                true,
                Some(5),
            );
            observation.levels.insert("thieving".into(), 5);
            observation
        };
        let ardy_second_empty = {
            let mut observation = combat_obs(
                ARDY_THIEVER_STAND,
                &[],
                &[("strength", 72)],
                &levels,
                &[
                    combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND),
                    combat_npc(9, "Guard", 22, true, ARDY_THIEVER_STAND),
                ],
                true,
                Some(9),
            );
            observation.levels.insert("thieving".into(), 5);
            observation
        };
        assert!(witness(
            CoreCase::ArdyFighter,
            &ardy_base,
            [&ardy_first_empty, &ardy_second_empty]
        )
        .qualify()
        .is_err());
        let chocolate = {
            let mut observation = ardy_second;
            observation
                .item_ids
                .insert(r289_item_id("chocolate_cake"), 1);
            observation
        };
        assert!(witness(
            CoreCase::ArdyFighter,
            &ardy_base,
            [&stolen, &ardy_first, &chocolate]
        )
        .qualify()
        .is_err());
    }

    fn prepared_combat_baseline(name: &str) -> (CoreCase, Observation) {
        let case = CoreCase::parse(name).unwrap_or_else(|error| panic!("{name}: {error}"));
        let (tile, food, items, worn_weapon) = match name {
            "green_dragon_prepared" => (
                GREEN_DRAGON_FIELD,
                GREEN_DRAGON_BASE_FOOD,
                vec![
                    (r289_item_id("lobster"), GREEN_DRAGON_BASE_FOOD),
                    (r289_item_id("rune_scimitar"), 1),
                ],
                false,
            ),
            "fire_giant_prepared" => (
                FIRE_GIANT_ROOM,
                FIRE_GIANT_FOOD,
                vec![
                    (r289_item_id("lobster"), FIRE_GIANT_FOOD),
                    (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                    (r289_item_id("rope"), 1),
                ],
                true,
            ),
            _ => panic!("unknown prepared combat case {name}"),
        };
        let mut baseline = combat_obs(
            tile,
            &items,
            &[("strength", 100)],
            &[
                ("attack", 40),
                ("strength", 40),
                ("defence", 40),
                ("hitpoints", 40),
            ],
            &[],
            false,
            None,
        );
        baseline.equipment_ids.clear();
        for id in [
            r289_item_id("rune_chainbody"),
            r289_item_id("rune_platelegs"),
            r289_item_id("rune_full_helm"),
        ] {
            baseline.equipment_ids.insert(id, 1);
        }
        if worn_weapon {
            baseline
                .equipment_ids
                .insert(r289_item_id("rune_scimitar"), 1);
        } else {
            baseline
                .equipment_ids
                .insert(r289_item_id("antidragonbreathshield"), 1);
        }
        assert_eq!(baseline.item_id(r289_item_id("lobster")), food);
        (case, baseline)
    }

    fn prepared_special_baseline() -> Observation {
        branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("dragon_dagger"), 1),
                (r289_item_id("rune_chainbody"), 1),
                (r289_item_id("rune_platelegs"), 1),
                (r289_item_id("rune_full_helm"), 1),
            ],
            &[("strength", 0)],
            &[
                ("attack", 70),
                ("strength", 70),
                ("defence", 70),
                ("hitpoints", 70),
            ],
            &[],
            BranchFacts {
                varps: &[(SA_ARMED_VARP, 0), (SA_ENERGY_VARP, 1000)],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        )
    }

    #[test]
    fn prepared_combat_baselines_fail_closed_on_defence_food_weapon_and_armour() {
        if !api::test_support::game_data_available() {
            return;
        }
        for name in ["green_dragon_prepared", "fire_giant_prepared"] {
            let (case, baseline) = prepared_combat_baseline(name);
            assert_eq!(case.scenario_name(), name);
            assert_eq!(
                case.card_name(),
                if name.starts_with("green") {
                    "GreenDragon"
                } else {
                    "FireGiant"
                }
            );
            validate_case_baseline(case, &baseline).unwrap();

            for id in [
                r289_item_id("rune_chainbody"),
                r289_item_id("rune_platelegs"),
                r289_item_id("rune_full_helm"),
            ] {
                let mut missing = baseline.clone();
                missing.equipment_ids.remove(&id);
                assert!(
                    validate_case_baseline(case, &missing).is_err(),
                    "{name} rejects missing worn armour {id}"
                );
            }
            for defence in [39, 41] {
                let mut wrong = baseline.clone();
                wrong.levels.insert("defence".into(), defence);
                assert!(
                    validate_case_baseline(case, &wrong).is_err(),
                    "{name} rejects base Defence {defence}"
                );
            }
            for delta in [-1, 1] {
                let mut wrong = baseline.clone();
                *wrong.item_ids.get_mut(&r289_item_id("lobster")).unwrap() += delta;
                assert!(
                    validate_case_baseline(case, &wrong).is_err(),
                    "{name} rejects an inexact food count"
                );
            }

            let mut wrong_weapon = baseline.clone();
            wrong_weapon.item_ids.remove(&r289_item_id("rune_scimitar"));
            wrong_weapon
                .equipment_ids
                .remove(&r289_item_id("rune_scimitar"));
            wrong_weapon
                .equipment_ids
                .insert(r289_item_id("adamant_scimitar"), 1);
            assert!(
                validate_case_baseline(case, &wrong_weapon).is_err(),
                "{name} requires Rune scimitar 1333 in its declared slot"
            );

            let mut seeded_loot = baseline.clone();
            seeded_loot.item_ids.insert(
                if name.starts_with("green") {
                    r289_item_id("dragon_bones")
                } else {
                    r289_item_id("big_bones")
                },
                1,
            );
            assert!(
                validate_case_baseline(case, &seeded_loot).is_err(),
                "{name} retains the empty-loot guard"
            );
        }
    }

    #[test]
    fn prepared_special_baseline_is_exact_and_preserves_original_special_case() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragonSpecialPrepared;
        assert_eq!(
            CoreCase::parse("green_dragon_special_prepared").unwrap(),
            case
        );
        assert_eq!(case.scenario_name(), "green_dragon_special_prepared");
        assert_eq!(case.card_name(), "GreenDragon");
        validate_case_catalog(case, CATALOG_COMMIT_A).unwrap();
        validate_case_catalog(case, CATALOG_COMMIT_B).unwrap();

        let baseline = prepared_special_baseline();
        validate_case_baseline(case, &baseline).unwrap();

        for (stat, expected) in [
            ("attack", 70),
            ("strength", 70),
            ("defence", 70),
            ("hitpoints", 70),
        ] {
            for actual in [expected - 1, expected + 1] {
                let mut wrong = baseline.clone();
                wrong.levels.insert(stat.into(), actual);
                assert!(
                    validate_case_baseline(case, &wrong).is_err(),
                    "prepared special rejects {stat}={actual}"
                );
            }
        }
        for count in [GREEN_DRAGON_FOOD - 1, GREEN_DRAGON_FOOD + 1] {
            let mut wrong = baseline.clone();
            wrong.item_ids.insert(r289_item_id("lobster"), count);
            assert!(
                validate_case_baseline(case, &wrong).is_err(),
                "prepared special rejects Lobster count {count}"
            );
        }
        for id in [
            r289_item_id("rune_chainbody"),
            r289_item_id("rune_platelegs"),
            r289_item_id("rune_full_helm"),
            r289_item_id("dragon_dagger"),
            r289_item_id("antidragonbreathshield"),
        ] {
            let mut missing = baseline.clone();
            missing.equipment_ids.remove(&id);
            assert!(
                validate_case_baseline(case, &missing).is_err(),
                "prepared special rejects missing worn gear {id}"
            );
        }
        let mut underfunded = baseline.clone();
        underfunded
            .varps
            .insert(SA_ENERGY_VARP, DRAGON_DAGGER_SPECIAL_COST - 1);
        assert!(validate_case_baseline(case, &underfunded).is_err());
        let mut armed = baseline.clone();
        armed.varps.insert(SA_ARMED_VARP, SA_ARMED_VALUE);
        assert!(validate_case_baseline(case, &armed).is_err());

        let mut original = baseline;
        original.levels.insert("defence".into(), 1);
        for id in [
            r289_item_id("rune_chainbody"),
            r289_item_id("rune_platelegs"),
            r289_item_id("rune_full_helm"),
        ] {
            original.equipment_ids.remove(&id);
        }
        validate_case_baseline(CoreCase::GreenDragonSpecial, &original).unwrap();
    }

    #[test]
    fn prepared_special_reuses_paid_special_defeat_further_work_and_style_gates() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragonSpecialPrepared;
        let baseline = prepared_special_baseline();
        let gear = [
            (r289_item_id("antidragonbreathshield"), 1),
            (r289_item_id("dragon_dagger"), 1),
            (r289_item_id("rune_chainbody"), 1),
            (r289_item_id("rune_platelegs"), 1),
            (r289_item_id("rune_full_helm"), 1),
        ];
        let levels = [
            ("attack", 70),
            ("strength", 70),
            ("defence", 70),
            ("hitpoints", 70),
        ];
        let engaged = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &gear,
            &[("strength", 60)],
            &levels,
            &[],
            BranchFacts {
                varps: &[(SA_ARMED_VARP, SA_ARMED_VALUE), (SA_ENERGY_VARP, 1000)],
                npcs: &[combat_npc(4, "Green dragon", 30, true, GREEN_DRAGON_FIELD)],
                in_combat: true,
                dormant_rocks: false,
            },
        );
        let spent = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &gear,
            &[("strength", 120)],
            &levels,
            &[],
            BranchFacts {
                varps: &[(SA_ARMED_VARP, 0), (SA_ENERGY_VARP, 750)],
                npcs: &[
                    combat_npc(4, "Green dragon", 0, false, GREEN_DRAGON_FIELD),
                    combat_npc(8, "Green dragon", 30, true, GREEN_DRAGON_FIELD),
                ],
                in_combat: true,
                dormant_rocks: false,
            },
        );
        let mut further = spent.clone();
        further.npc_facts = vec![combat_npc(8, "Green dragon", 25, true, GREEN_DRAGON_FIELD)];

        assert!(
            witness(case, &baseline, [&engaged, &spent, &further])
                .qualify()
                .is_ok(),
            "prepared special keeps the no-loot option contract"
        );
        assert!(
            witness(case, &baseline, [&engaged, &spent])
                .qualify()
                .is_err(),
            "defeat without further selected work must fail"
        );

        let mut unpaid_engaged = engaged.clone();
        unpaid_engaged.varps.insert(SA_ENERGY_VARP, 1000);
        let mut unpaid_spent = spent.clone();
        unpaid_spent.varps.insert(SA_ENERGY_VARP, 1000);
        let mut unpaid_further = further.clone();
        unpaid_further.varps.insert(SA_ENERGY_VARP, 1000);
        assert!(witness(
            case,
            &baseline,
            [&unpaid_engaged, &unpaid_spent, &unpaid_further]
        )
        .qualify()
        .is_err());

        let mut unarmed_engaged = engaged;
        unarmed_engaged.varps.insert(SA_ARMED_VARP, 0);
        let mut unarmed_spent = spent;
        unarmed_spent.varps.insert(SA_ARMED_VARP, 0);
        let mut unarmed_further = further;
        unarmed_further.varps.insert(SA_ARMED_VARP, 0);
        assert!(witness(
            case,
            &baseline,
            [&unarmed_engaged, &unarmed_spent, &unarmed_further]
        )
        .qualify()
        .is_err());
    }

    #[test]
    fn prepared_combat_reuses_strict_defeat_loot_and_further_work_qualification() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (name, target, loot) in [
            (
                "green_dragon_prepared",
                "Green dragon",
                r289_item_id("dragon_bones"),
            ),
            (
                "fire_giant_prepared",
                "Fire giant",
                r289_item_id("big_bones"),
            ),
        ] {
            let (case, baseline) = prepared_combat_baseline(name);
            let tile = baseline.tile.unwrap();

            let mut first = baseline.clone();
            first.npc_facts = vec![combat_npc(2, target, 50, true, tile)];
            first.local_in_combat = true;
            first.local_target_npc = Some(2);

            let mut defeated_and_next = baseline.clone();
            defeated_and_next
                .xp
                .insert("strength".into(), baseline.skill_xp("strength") + 10);
            defeated_and_next.item_ids.insert(loot, 1);
            defeated_and_next.npc_facts = vec![
                combat_npc(2, target, 0, false, tile),
                combat_npc(7, target, 40, true, tile),
            ];
            defeated_and_next.local_in_combat = true;
            defeated_and_next.local_target_npc = Some(7);

            let mut further = defeated_and_next.clone();
            further.npc_facts = vec![combat_npc(7, target, 35, true, tile)];

            assert!(
                witness(case, &baseline, [&first, &defeated_and_next, &further])
                    .qualify()
                    .is_ok(),
                "{name} qualifies through the unchanged strict combat observer"
            );
            assert!(
                witness(case, &baseline, [&first, &defeated_and_next])
                    .qualify()
                    .is_err(),
                "{name} rejects defeat and loot without further work"
            );

            let mut no_loot = defeated_and_next.clone();
            no_loot.item_ids.remove(&loot);
            let mut no_loot_further = further.clone();
            no_loot_further.item_ids.remove(&loot);
            assert!(
                witness(case, &baseline, [&first, &no_loot, &no_loot_further])
                    .qualify()
                    .is_err(),
                "{name} rejects defeat without exact loot"
            );

            let mut no_defeat = further.clone();
            no_defeat.npc_facts = vec![
                combat_npc(2, target, 30, true, tile),
                combat_npc(7, target, 35, true, tile),
            ];
            assert!(
                witness(case, &baseline, [&first, &no_defeat, &no_defeat])
                    .qualify()
                    .is_err(),
                "{name} rejects loot and engagements without a defeat"
            );
        }
    }

    #[test]
    fn old_catalog_explicitly_refuses_cut_string_mode() {
        let error =
            validate_case_catalog(CoreCase::BankFletcherCutString, CATALOG_COMMIT_A).unwrap_err();
        assert!(error.contains("has no mode setting"), "{error}");
        validate_case_catalog(CoreCase::BankFletcherCutString, CATALOG_COMMIT_B).unwrap();
        validate_case_catalog(CoreCase::BankFletcherString, CATALOG_COMMIT_A).unwrap();
        let staff_error =
            validate_case_catalog(CoreCase::SuperheaterFireBattlestaff, CATALOG_COMMIT_A)
                .unwrap_err();
        assert!(
            staff_error.contains("requires Staff of fire"),
            "{staff_error}"
        );
        validate_case_catalog(CoreCase::SuperheaterFireBattlestaff, CATALOG_COMMIT_B).unwrap();
        validate_case_catalog(CoreCase::Superheater, CATALOG_COMMIT_A).unwrap();
        validate_case_catalog(CoreCase::SuperheaterSteel, CATALOG_COMMIT_A).unwrap();
        for case in [CoreCase::AlcherLow, CoreCase::AlcherFireBattlestaff] {
            for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
                let error = validate_case_catalog(case, commit).unwrap_err();
                assert!(
                    error.contains("High-only") && error.contains("96410ec5"),
                    "{error}"
                );
            }
            validate_case_catalog(case, REFERENCE_COMMIT_964).unwrap();
        }
        for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
            let error = validate_case_catalog(CoreCase::AlcherSwarmDrain, commit).unwrap_err();
            assert!(
                error.contains("batch a whole trip") && error.contains("96410ec5"),
                "{error}"
            );
        }
        validate_case_catalog(CoreCase::AlcherSwarmDrain, REFERENCE_COMMIT_964).unwrap();
        for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
            let error = validate_case_catalog(CoreCase::HerbCleanerEmptyBank, commit).unwrap_err();
            assert!(
                error.contains("eventual empty-bank Stop") && error.contains("96410ec5"),
                "{error}"
            );
        }
        validate_case_catalog(CoreCase::HerbCleanerEmptyBank, REFERENCE_COMMIT_964).unwrap();
        validate_case_catalog(CoreCase::Alcher, CATALOG_COMMIT_A).unwrap();
        validate_case_catalog(CoreCase::AlcherDefaults, CATALOG_COMMIT_B).unwrap();
        for case in [
            CoreCase::AlcherCustomAlias,
            CoreCase::AlcherCustomName,
            CoreCase::DartFletcher,
            CoreCase::DartFletcherIron,
            CoreCase::HerbCleaner,
            CoreCase::HerbCleanerNamed,
            CoreCase::GemCutter,
            CoreCase::GemCutterNamed,
            CoreCase::DoorOpener,
            CoreCase::DoorOpenerGate,
            CoreCase::GnomeCourse,
            CoreCase::GnomeCourseRadius,
            CoreCase::FlaxPicker,
            CoreCase::Superheater,
            CoreCase::SuperheaterSteel,
            CoreCase::ChickenKillerBank,
            CoreCase::VialFiller,
            CoreCase::VialFillerEast,
            CoreCase::PotionMaker,
            CoreCase::PotionMakerNamed,
            CoreCase::TannerBot,
            CoreCase::TannerBotHard,
            CoreCase::RuneCrafter,
            CoreCase::RuneCrafterEarth,
            CoreCase::MuleCrafter,
            CoreCase::ArdyCakes,
            CoreCase::ArdyThiever,
            CoreCase::ArdyThieverKnight,
            CoreCase::GnomeChop,
            CoreCase::GnomeFletchShort,
            CoreCase::GnomeFletchLong,
            CoreCase::CoalTrucks,
            CoreCase::CookBot,
            CoreCase::CookBotLobster,
            CoreCase::SmelterBot,
            CoreCase::SmelterBotSteel,
            CoreCase::FlaxSpinner,
            CoreCase::FlaxAio,
            CoreCase::FlaxAioPick,
            CoreCase::FlaxAioSpin,
            CoreCase::HerbloreSecondaries,
            CoreCase::HerbloreSecondariesNewt,
            CoreCase::ChaosDruid,
            CoreCase::MossGiant,
            CoreCase::HillGiant,
            CoreCase::AutoFighter,
            CoreCase::AutoFighterRange,
            CoreCase::RockCrab,
            CoreCase::RockCrabRange,
            CoreCase::GreenDragon,
            CoreCase::GreenDragonSpecial,
            CoreCase::GreenDragonPotions,
            CoreCase::FireGiant,
            CoreCase::ArdyFighter,
            CoreCase::GreenDragonBank,
            CoreCase::GreenDragonTele,
            CoreCase::FireGiantApproach,
            CoreCase::FireGiantBank,
            CoreCase::AioTeleport,
            CoreCase::AioTeleportFalador,
            CoreCase::AioTeleportNoStaff,
            CoreCase::ShopBuyout,
            CoreCase::ShopBuyoutAubury,
            CoreCase::ShopBuyoutLowe,
            CoreCase::ShopBuyoutHickton,
            CoreCase::ShopBuyoutHarry,
            CoreCase::ShopBuyoutBetty,
            CoreCase::ShopBuyoutGerrant,
            CoreCase::SmithingBot,
            CoreCase::SmithingBotPlatebody,
            CoreCase::LeatherCrafter,
            CoreCase::LeatherCrafterHardBody,
            CoreCase::Firemaker,
            CoreCase::FiremakerOak,
        ] {
            // ClimbingBoots is deliberately absent from this loop: it asserts
            // catalog support for 100ad/8e7, and the card only exists from the
            // 964 reference (see
            // climbing_boots_injects_match_the_frozen_reference_card_schema).
            validate_case_catalog(case, CATALOG_COMMIT_A).unwrap();
            validate_case_catalog(case, CATALOG_COMMIT_B).unwrap();
        }
    }

    /// The branch frame's varps, NPC lives and local combat flags.
    struct BranchFacts<'a> {
        varps: &'a [(i32, i32)],
        npcs: &'a [BoundedNpc],
        in_combat: bool,
        dormant_rocks: bool,
    }

    /// The fight frame's NPC lives and local combat state.
    struct FightFacts<'a> {
        npcs: &'a [BoundedNpc],
        local_in_combat: bool,
        local_target_npc: Option<usize>,
    }

    /// The bank trip's session fields.
    struct BankSession {
        generation: u64,
        open: bool,
    }

    /// One frame for the four option branches: exact items, worn gear, stats,
    /// varps, NPC lives, and the local combat flags the branch reads.
    fn branch_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        equipment_ids: &[(i32, i32)],
        xp: &[(&str, i32)],
        levels: &[(&str, i32)],
        effective: &[(&str, i32)],
        facts: BranchFacts<'_>,
    ) -> Observation {
        let BranchFacts {
            varps,
            npcs,
            in_combat,
            dormant_rocks,
        } = facts;
        let mut observation = resource_obs(tile, item_ids, &[], equipment_ids, xp, levels);
        for (id, value) in varps {
            observation.varps.insert(*id, *value);
        }
        for (name, level) in effective {
            observation.effective_levels.insert((*name).into(), *level);
        }
        observation.npc_facts = npcs.to_vec();
        observation.local_in_combat = in_combat;
        observation.local_target_npc = npcs.first().map(|npc| npc.index);
        observation.local_health = 40;
        observation.dormant_rocks_seen = dormant_rocks;
        observation
    }

    fn bow_gear() -> Vec<(i32, i32)> {
        vec![
            (r289_item_id("maple_shortbow"), 1),
            (r289_item_id("bronze_arrow"), 200),
        ]
    }

    #[test]
    fn ranged_branches_need_the_sources_own_mode_and_projectile_spend() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (name, card) in [
            ("auto_fighter_range", "AutoFighter"),
            ("rock_crab_range", "RockCrab"),
        ] {
            let case = CoreCase::parse(name).expect("range case registered");
            assert_eq!(case.scenario_name(), name);
            assert_eq!(case.card_name(), card);
            let spec = combat_spec(case).expect("range spec");
            assert_eq!(spec.style, CombatStyleWitness::Ranged);
            assert_eq!(spec.projectile, Some(r289_item_id("bronze_arrow")));
        }

        // A melee loadout, a low Ranged level, or a missing half of the ranged
        // pair must all refuse the Start baseline.
        let crab_baseline = branch_obs(
            ROCK_CRAB_SAFE_STAND,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &bow_gear(),
            &[("ranged", 0)],
            &[("ranged", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: true,
            },
        );
        let crab_case = CoreCase::RockCrabRange;
        validate_case_baseline(crab_case, &crab_baseline).unwrap();
        let mut melee_kit = crab_baseline.clone();
        melee_kit.equipment_ids.clear();
        melee_kit
            .equipment_ids
            .insert(r289_item_id("adamant_scimitar"), 1);
        assert!(validate_case_baseline(crab_case, &melee_kit).is_err());
        let mut bag_bow = crab_baseline.clone();
        bag_bow
            .equipment_ids
            .remove(&r289_item_id("maple_shortbow"));
        bag_bow.item_ids.insert(r289_item_id("maple_shortbow"), 1);
        assert!(validate_case_baseline(crab_case, &bag_bow).is_err());
        let mut no_arrows = crab_baseline.clone();
        no_arrows
            .equipment_ids
            .remove(&r289_item_id("bronze_arrow"));
        assert!(validate_case_baseline(crab_case, &no_arrows).is_err());
        let mut low_ranged = crab_baseline.clone();
        low_ranged.levels.insert("ranged".into(), 1);
        assert!(validate_case_baseline(crab_case, &low_ranged).is_err());
        let mut awake_rocks = crab_baseline.clone();
        awake_rocks.dormant_rocks_seen = false;
        assert!(validate_case_baseline(crab_case, &awake_rocks).is_err());

        // Rocks into a crab, rapid mode, and a stack that actually shrinks: the
        // real sweep branch qualifies.
        let rocks = ROCK_CRAB_SPOT;
        let first = branch_obs(
            ROCK_CRAB_SAFE_STAND,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[
                (r289_item_id("maple_shortbow"), 1),
                (r289_item_id("bronze_arrow"), 199),
            ],
            &[("ranged", 12)],
            &[("ranged", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[(COMBAT_MODE_VARP, RAPID_COMBAT_MODE)],
                npcs: &[
                    combat_npc(3, "Rocks", 0, false, rocks),
                    combat_npc(7, "Rock Crab", 30, true, rocks),
                ],
                in_combat: true,
                dormant_rocks: true,
            },
        );
        let defeat = branch_obs(
            ROCK_CRAB_SAFE_STAND,
            &[(r289_item_id("lobster"), ROCK_CRAB_FOOD)],
            &[
                (r289_item_id("maple_shortbow"), 1),
                (r289_item_id("bronze_arrow"), 196),
            ],
            &[("ranged", 34)],
            &[("ranged", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[(COMBAT_MODE_VARP, RAPID_COMBAT_MODE)],
                npcs: &[
                    combat_npc(7, "Rock Crab", 0, false, rocks),
                    combat_npc(9, "Rock Crab", 30, true, rocks),
                ],
                in_combat: true,
                dormant_rocks: true,
            },
        );
        assert!(
            witness(crab_case, &crab_baseline, [&first, &defeat, &defeat])
                .qualify()
                .is_ok()
        );

        // The witness only accumulates positive transitions, so a flaw has to
        // hold in every observed frame — a later frame that restores the
        // transition would mask a real false positive.
        fn flawed(
            first: &Observation,
            defeat: &Observation,
            flaw: &dyn Fn(&mut Observation),
        ) -> [Observation; 3] {
            let mut frames = [first.clone(), defeat.clone(), defeat.clone()];
            for frame in &mut frames {
                flaw(frame);
            }
            frames
        }

        // Strength XP instead of Ranged: the melee substitution this cell excludes.
        let melee_xp = flawed(&first, &defeat, &|frame| {
            frame.xp.insert("strength".into(), 40);
            frame.xp.insert("ranged".into(), 0);
        });
        assert!(witness(crab_case, &crab_baseline, melee_xp.iter())
            .qualify()
            .is_err());
        // A non-rapid combat mode never proves the source selected `rapid`.
        let slow_mode = flawed(&first, &defeat, &|frame| {
            frame.varps.insert(COMBAT_MODE_VARP, 0);
        });
        assert!(witness(crab_case, &crab_baseline, slow_mode.iter())
            .qualify()
            .is_err());
        // A stack that never shrinks is carried ammunition, not an arrow fired.
        let no_spend = flawed(&first, &defeat, &|frame| {
            frame
                .equipment_ids
                .insert(r289_item_id("bronze_arrow"), 200);
        });
        assert!(witness(crab_case, &crab_baseline, no_spend.iter())
            .qualify()
            .is_err());

        // AutoFighter's Guard branch shares the ranged witness, not the crab one.
        let guard_baseline = branch_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &bow_gear(),
            &[("ranged", 0)],
            &[("ranged", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(CoreCase::AutoFighterRange, &guard_baseline).unwrap();
        let mut crab_stand = guard_baseline;
        crab_stand.tile = Some(ROCK_CRAB_SAFE_STAND);
        assert!(validate_case_baseline(CoreCase::AutoFighterRange, &crab_stand).is_err());
    }

    #[test]
    fn special_branch_needs_an_armed_bar_and_a_paid_pool() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragonSpecial;
        let baseline = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("dragon_dagger"), 1),
            ],
            &[("strength", 0)],
            &[("attack", 60), ("strength", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[(SA_ARMED_VARP, 0), (SA_ENERGY_VARP, 1000)],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();

        // A weapon with no special, a shield-only kit, or an already-armed bar
        // cannot start this branch.
        let mut scimitar = baseline.clone();
        scimitar.equipment_ids.clear();
        scimitar
            .equipment_ids
            .insert(r289_item_id("antidragonbreathshield"), 1);
        scimitar
            .equipment_ids
            .insert(r289_item_id("rune_scimitar"), 1);
        assert!(validate_case_baseline(case, &scimitar).is_err());
        let mut armed_start = baseline.clone();
        armed_start.varps.insert(SA_ARMED_VARP, SA_ARMED_VALUE);
        assert!(validate_case_baseline(case, &armed_start).is_err());

        let dragon = GREEN_DRAGON_FIELD;
        let engaged = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("dragon_dagger"), 1),
            ],
            &[("strength", 60)],
            &[("attack", 60), ("strength", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[(SA_ARMED_VARP, SA_ARMED_VALUE), (SA_ENERGY_VARP, 1000)],
                npcs: &[combat_npc(4, "Green dragon", 30, true, dragon)],
                in_combat: true,
                dormant_rocks: false,
            },
        );
        let spent = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("dragon_dagger"), 1),
            ],
            &[("strength", 120)],
            &[("attack", 60), ("strength", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[(SA_ARMED_VARP, 0), (SA_ENERGY_VARP, 750)],
                npcs: &[
                    combat_npc(4, "Green dragon", 0, false, dragon),
                    combat_npc(8, "Green dragon", 30, true, dragon),
                ],
                in_combat: true,
                dormant_rocks: false,
            },
        );
        assert!(witness(case, &baseline, [&engaged, &spent, &spent])
            .qualify()
            .is_ok());

        // A queued bar with no payment, or a payment with no arming, fails: the
        // flaw has to hold in every frame, because the witness only accumulates
        // positive transitions.
        let armed_but_unpaid = |frame: &mut Observation| {
            frame.varps.insert(SA_ARMED_VARP, SA_ARMED_VALUE);
            frame.varps.insert(SA_ENERGY_VARP, 1000);
        };
        let mut queued_engaged = engaged.clone();
        armed_but_unpaid(&mut queued_engaged);
        let mut queued_spent = spent.clone();
        armed_but_unpaid(&mut queued_spent);
        assert!(witness(
            case,
            &baseline,
            [&queued_engaged, &queued_spent, &queued_spent]
        )
        .qualify()
        .is_err());
        let paid_but_unarmed = |frame: &mut Observation| {
            frame.varps.insert(SA_ARMED_VARP, 0);
            frame.varps.insert(SA_ENERGY_VARP, 750);
        };
        let mut drained_engaged = engaged;
        paid_but_unarmed(&mut drained_engaged);
        let mut drained_spent = spent;
        paid_but_unarmed(&mut drained_spent);
        assert!(witness(
            case,
            &baseline,
            [&drained_engaged, &drained_spent, &drained_spent]
        )
        .qualify()
        .is_err());
    }

    #[test]
    fn potion_branch_needs_a_dose_and_its_native_boost() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragonPotions;
        let baseline = branch_obs(
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lobster"), GREEN_DRAGON_FOOD),
                (r289_item_id("3dose2attack"), 1),
                (r289_item_id("3dose2strength"), 1),
            ],
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("rune_scimitar"), 1),
            ],
            &[("strength", 0)],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[("attack", 40), ("strength", 40)],
            BranchFacts {
                varps: &[(SA_ENERGY_VARP, 1000)],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();

        // A seeded two-dose flask, a pre-existing boost, or a mage kit is not a
        // prepared potion branch.
        let mut seeded_dose = baseline.clone();
        seeded_dose.item_ids.insert(r289_item_id("2dose2attack"), 1);
        assert!(validate_case_baseline(case, &seeded_dose).is_err());
        let mut preboosted = baseline.clone();
        preboosted.effective_levels.insert("attack".into(), 47);
        assert!(validate_case_baseline(case, &preboosted).is_err());
        let mut bag_potions = baseline.clone();
        bag_potions.item_ids.remove(&r289_item_id("3dose2attack"));
        assert!(validate_case_baseline(case, &bag_potions).is_err());

        let dragon = GREEN_DRAGON_FIELD;
        let fight = [
            (r289_item_id("lobster"), GREEN_DRAGON_FOOD),
            (r289_item_id("2dose2attack"), 1),
            (r289_item_id("3dose2strength"), 1),
        ];
        let sip = branch_obs(
            GREEN_DRAGON_FIELD,
            &fight,
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("rune_scimitar"), 1),
            ],
            &[("strength", 60)],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[("attack", 47), ("strength", 40)],
            BranchFacts {
                varps: &[(SA_ENERGY_VARP, 1000)],
                npcs: &[combat_npc(4, "Green dragon", 30, true, dragon)],
                in_combat: true,
                dormant_rocks: false,
            },
        );
        let boosted = branch_obs(
            GREEN_DRAGON_FIELD,
            &fight,
            &[
                (r289_item_id("antidragonbreathshield"), 1),
                (r289_item_id("rune_scimitar"), 1),
            ],
            &[("strength", 120)],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[("attack", 47), ("strength", 40)],
            BranchFacts {
                varps: &[(SA_ENERGY_VARP, 1000)],
                npcs: &[
                    combat_npc(4, "Green dragon", 0, false, dragon),
                    combat_npc(8, "Green dragon", 30, true, dragon),
                ],
                in_combat: true,
                dormant_rocks: false,
            },
        );
        assert!(witness(case, &baseline, [&sip, &boosted, &boosted])
            .qualify()
            .is_ok());

        // A dose with no boost, and a boost with no dose, both fail: the flaw has
        // to hold in every frame, because the witness only accumulates positive
        // transitions.
        let no_boost = |frame: &mut Observation| {
            frame.effective_levels.insert("attack".into(), 40);
        };
        let mut dose_sip = sip.clone();
        no_boost(&mut dose_sip);
        let mut dose_boosted = boosted.clone();
        no_boost(&mut dose_boosted);
        assert!(
            witness(case, &baseline, [&dose_sip, &dose_boosted, &dose_boosted])
                .qualify()
                .is_err()
        );
        let unswapped = |frame: &mut Observation| {
            frame.item_ids.insert(r289_item_id("3dose2attack"), 1);
            frame.item_ids.remove(&r289_item_id("2dose2attack"));
        };
        let mut carried_sip = sip;
        unswapped(&mut carried_sip);
        let mut carried_boosted = boosted;
        unswapped(&mut carried_boosted);
        assert!(witness(
            case,
            &baseline,
            [&carried_sip, &carried_boosted, &carried_boosted]
        )
        .qualify()
        .is_err());
    }

    #[test]
    fn green_dragon_base_requires_the_full_ordinary_trip_food() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragon;
        let baseline = branch_obs(
            GREEN_DRAGON_FIELD,
            &[(r289_item_id("lobster"), GREEN_DRAGON_FOOD)],
            &[
                (r289_item_id("rune_scimitar"), 1),
                (r289_item_id("antidragonbreathshield"), 1),
            ],
            &[],
            &[("attack", 40), ("strength", 40), ("hitpoints", 40)],
            &[],
            BranchFacts {
                varps: &[],
                npcs: &[],
                in_combat: false,
                dormant_rocks: false,
            },
        );
        assert!(validate_case_baseline(case, &baseline).is_err());
    }

    fn ardy_fight_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        thieving_xp: i32,
        strength_xp: i32,
        thieving: i32,
        fight: FightFacts<'_>,
    ) -> Observation {
        let FightFacts {
            npcs,
            local_in_combat,
            local_target_npc,
        } = fight;
        let mut observation = ardy_obs(tile, item_ids, bank_ids, thieving_xp, thieving);
        observation.xp.insert("strength".into(), strength_xp);
        observation
            .levels
            .insert("attack".into(), COMBAT_ATTACK_LEVEL);
        observation
            .levels
            .insert("strength".into(), COMBAT_ATTACK_LEVEL);
        observation
            .levels
            .insert("hitpoints".into(), COMBAT_ATTACK_LEVEL);
        observation
            .equipment_ids
            .insert(r289_item_id("adamant_scimitar"), 1);
        observation.npc_facts = npcs.to_vec();
        observation.local_in_combat = local_in_combat;
        observation.local_target_npc = local_target_npc;
        observation.local_health = 40;
        observation
    }

    #[test]
    fn alternate_druid_camps_need_their_own_field_prereqs_and_target_identity() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [
            ("attack", 40),
            ("strength", 40),
            ("hitpoints", 40),
            ("thieving", 46),
            ("agility", 1),
        ];
        let tower_base = combat_obs(
            CHAOS_DRUID_TOWER_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 0)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::ChaosDruidTower, &tower_base).unwrap();
        let mut low_thieving = tower_base.clone();
        low_thieving.levels.insert("thieving".into(), 45);
        assert!(validate_case_baseline(CoreCase::ChaosDruidTower, &low_thieving).is_err());
        let mut edgeville = tower_base.clone();
        edgeville.tile = Some(CHAOS_DRUID_FIELD);
        assert!(validate_case_baseline(CoreCase::ChaosDruidTower, &edgeville).is_err());

        let tower_first = combat_obs(
            CHAOS_DRUID_TOWER_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 12)],
            &levels,
            &[combat_npc(
                2,
                "Chaos druid",
                20,
                true,
                CHAOS_DRUID_TOWER_FIELD,
            )],
            true,
            Some(2),
        );
        let tower_second = combat_obs(
            CHAOS_DRUID_TOWER_FIELD,
            &[
                (r289_item_id("lobster"), CHAOS_DRUID_FOOD),
                (r289_item_id("unidentified_guam"), 1),
            ],
            &[("strength", 40)],
            &levels,
            &[
                combat_npc(2, "Chaos druid", 0, false, CHAOS_DRUID_TOWER_FIELD),
                combat_npc(6, "Chaos druid", 18, true, CHAOS_DRUID_TOWER_FIELD),
            ],
            true,
            Some(6),
        );
        assert!(witness(
            CoreCase::ChaosDruidTower,
            &tower_base,
            [&tower_first, &tower_second, &tower_second]
        )
        .qualify()
        .is_ok());
        // Warrior name is the Yanille identity; Tower must keep Chaos druid.
        let mut warrior_first = tower_first.clone();
        warrior_first.npc_facts = vec![combat_npc(
            2,
            "Chaos druid warrior",
            20,
            true,
            CHAOS_DRUID_TOWER_FIELD,
        )];
        let mut warrior_second = tower_second.clone();
        warrior_second.npc_facts = vec![
            combat_npc(2, "Chaos druid warrior", 0, false, CHAOS_DRUID_TOWER_FIELD),
            combat_npc(6, "Chaos druid warrior", 18, true, CHAOS_DRUID_TOWER_FIELD),
        ];
        assert!(witness(
            CoreCase::ChaosDruidTower,
            &tower_base,
            [&warrior_first, &warrior_second, &warrior_second]
        )
        .qualify()
        .is_err());
        // Style XP without selected loot cannot qualify the tower cell.
        let mut no_loot = tower_second;
        no_loot.item_ids.remove(&r289_item_id("unidentified_guam"));
        assert!(witness(
            CoreCase::ChaosDruidTower,
            &tower_base,
            [&tower_first, &no_loot, &no_loot]
        )
        .qualify()
        .is_err());

        let yanille_levels = [
            ("attack", 40),
            ("strength", 40),
            ("hitpoints", 40),
            ("agility", 40),
            ("thieving", 1),
        ];
        let yanille_base = combat_obs(
            CHAOS_DRUID_YANILLE_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 0)],
            &yanille_levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(CoreCase::ChaosDruidYanille, &yanille_base).unwrap();
        let mut low_agility = yanille_base.clone();
        low_agility.levels.insert("agility".into(), 39);
        assert!(validate_case_baseline(CoreCase::ChaosDruidYanille, &low_agility).is_err());
        let mut tower_stand = yanille_base.clone();
        tower_stand.tile = Some(CHAOS_DRUID_TOWER_FIELD);
        assert!(validate_case_baseline(CoreCase::ChaosDruidYanille, &tower_stand).is_err());

        let yanille_first = combat_obs(
            CHAOS_DRUID_YANILLE_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 12)],
            &yanille_levels,
            &[combat_npc(
                3,
                "Chaos druid warrior",
                22,
                true,
                CHAOS_DRUID_YANILLE_FIELD,
            )],
            true,
            Some(3),
        );
        let yanille_second = combat_obs(
            CHAOS_DRUID_YANILLE_FIELD,
            &[
                (r289_item_id("lobster"), CHAOS_DRUID_FOOD),
                (r289_item_id("naturerune"), 1),
            ],
            &[("strength", 44)],
            &yanille_levels,
            &[
                combat_npc(
                    3,
                    "Chaos druid warrior",
                    0,
                    false,
                    CHAOS_DRUID_YANILLE_FIELD,
                ),
                combat_npc(
                    9,
                    "Chaos druid warrior",
                    20,
                    true,
                    CHAOS_DRUID_YANILLE_FIELD,
                ),
            ],
            true,
            Some(9),
        );
        assert!(witness(
            CoreCase::ChaosDruidYanille,
            &yanille_base,
            [&yanille_first, &yanille_second, &yanille_second]
        )
        .qualify()
        .is_ok());
        // Non-warrior Chaos druid identity fails Yanille.
        let mut plain_first = yanille_first;
        plain_first.npc_facts = vec![combat_npc(
            3,
            "Chaos druid",
            22,
            true,
            CHAOS_DRUID_YANILLE_FIELD,
        )];
        let mut plain_second = yanille_second;
        plain_second.npc_facts = vec![
            combat_npc(3, "Chaos druid", 0, false, CHAOS_DRUID_YANILLE_FIELD),
            combat_npc(9, "Chaos druid", 20, true, CHAOS_DRUID_YANILLE_FIELD),
        ];
        assert!(witness(
            CoreCase::ChaosDruidYanille,
            &yanille_base,
            [&plain_first, &plain_second, &plain_second]
        )
        .qualify()
        .is_err());
    }

    /// The fixtures' `Observation`s overflow the default 2 MiB test-thread
    /// stack in a debug build, so the checks run on a thread with a larger one.
    #[test]
    fn fight_guard_response_needs_a_kill_and_rejects_the_flee_kite() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(fight_guard_response_checks)
            .expect("spawn the check thread")
            .join()
            .expect("fight guard response checks");
    }

    fn fight_guard_response_checks() {
        let cakes_base = ardy_fight_obs(
            ARDY_CAKES_STAND,
            &[(r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES)],
            &[],
            0,
            0,
            5,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        validate_case_baseline(CoreCase::ArdyCakesFight, &cakes_base).unwrap();
        let mut no_weapon = cakes_base.clone();
        no_weapon.equipment_ids.clear();
        assert!(validate_case_baseline(CoreCase::ArdyCakesFight, &no_weapon).is_err());
        let mut low_attack = cakes_base.clone();
        low_attack.levels.insert("attack".into(), 1);
        assert!(validate_case_baseline(CoreCase::ArdyCakesFight, &low_attack).is_err());

        let stolen = ardy_fight_obs(
            ARDY_CAKES_STAND,
            &[
                (r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES),
                (r289_item_id("cake"), 1),
            ],
            &[],
            16,
            0,
            5,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        let engaged = ardy_fight_obs(
            ARDY_CAKES_STAND,
            &[
                (r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES),
                (r289_item_id("cake"), 1),
            ],
            &[],
            16,
            12,
            5,
            FightFacts {
                npcs: &[combat_npc(4, "Guard", 22, true, ARDY_CAKES_STAND)],
                local_in_combat: true,
                local_target_npc: Some(4),
            },
        );
        let killed = ardy_fight_obs(
            ARDY_CAKES_STAND,
            &[
                (r289_item_id("knife"), ARDY_CAKES_BALLAST_KNIVES),
                (r289_item_id("cake"), 1),
            ],
            &[],
            16,
            40,
            5,
            FightFacts {
                npcs: &[combat_npc(4, "Guard", 0, false, ARDY_CAKES_STAND)],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        assert!(witness(
            CoreCase::ArdyCakesFight,
            &cakes_base,
            [&stolen, &engaged, &killed]
        )
        .qualify()
        .is_ok());
        // Steal alone is the Flee core shape; Fight needs the kill.
        assert!(witness(CoreCase::ArdyCakesFight, &cakes_base, [&stolen])
            .qualify()
            .is_err());
        // Landing on the Flee kite tile fails this branch.
        let mut fled = killed.clone();
        fled.tile = Some(ARDY_FLEE_TILE);
        assert!(witness(
            CoreCase::ArdyCakesFight,
            &cakes_base,
            [&stolen, &engaged, &fled]
        )
        .qualify()
        .is_err());
        // Chocolate cake is not stall food.
        let mut wrong = stolen;
        wrong.item_ids.insert(r289_item_id("chocolate_cake"), 1);
        assert!(witness(
            CoreCase::ArdyCakesFight,
            &cakes_base,
            [&wrong, &engaged, &killed]
        )
        .qualify()
        .is_err());

        let thiever_base = ardy_fight_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 8)],
            &[],
            0,
            0,
            99,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        validate_case_baseline(CoreCase::ArdyThieverFight, &thiever_base).unwrap();
        let mut low_thieving = thiever_base.clone();
        low_thieving.levels.insert("thieving".into(), 98);
        assert!(validate_case_baseline(CoreCase::ArdyThieverFight, &low_thieving).is_err());
        let mut unprepared = thiever_base.clone();
        unprepared.item_ids.remove(&r289_item_id("cake"));
        assert!(validate_case_baseline(CoreCase::ArdyThieverFight, &unprepared).is_err());
        let mut seeded_coins = thiever_base.clone();
        seeded_coins.item_ids.insert(r289_item_id("coins"), 30);
        assert!(validate_case_baseline(CoreCase::ArdyThieverFight, &seeded_coins).is_err());
        let pickpocketed = ardy_fight_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("coins"), 30), (r289_item_id("cake"), 1)],
            &[],
            484,
            0,
            99,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        let fight = ardy_fight_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("coins"), 30), (r289_item_id("cake"), 1)],
            &[],
            484,
            20,
            99,
            FightFacts {
                npcs: &[combat_npc(5, "Guard", 22, true, ARDY_THIEVER_STAND)],
                local_in_combat: true,
                local_target_npc: Some(5),
            },
        );
        let killed_guard = ardy_fight_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("coins"), 30), (r289_item_id("cake"), 1)],
            &[],
            484,
            48,
            99,
            FightFacts {
                npcs: &[combat_npc(5, "Guard", 0, false, ARDY_THIEVER_STAND)],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        let mut deposited = ardy_fight_obs(
            ARDY_BANK,
            &[(r289_item_id("cake"), 1)],
            &[(r289_item_id("coins"), 30)],
            484,
            48,
            99,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        let mut returned = ardy_fight_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 1)],
            &[],
            484,
            48,
            99,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        returned.bank_generation = 2;
        let mut further = ardy_fight_obs(
            ARDY_THIEVER_STAND,
            &[(r289_item_id("coins"), 30), (r289_item_id("cake"), 1)],
            &[],
            952,
            48,
            99,
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        further.bank_generation = 2;
        assert!(witness(
            CoreCase::ArdyThieverFight,
            &thiever_base,
            [
                &pickpocketed,
                &fight,
                &killed_guard,
                &deposited,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_ok());
        // Flee kite before the kill fails the Fight branch even if banking completes.
        let mut fled_mid = fight;
        fled_mid.tile = Some(ARDY_FLEE_TILE);
        assert!(witness(
            CoreCase::ArdyThieverFight,
            &thiever_base,
            [
                &pickpocketed,
                &fled_mid,
                &killed_guard,
                &deposited,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
        // Bank cycle without a kill is the Flee cell, not Fight.
        assert!(witness(
            CoreCase::ArdyThieverFight,
            &thiever_base,
            [&pickpocketed, &deposited, &returned, &further]
        )
        .qualify()
        .is_err());

        // The prepared Guard fight can finish before the first pickpocket:
        // the kill counts from Start.
        let stall_fight = ardy_fight_obs(
            ARDY_CAKES_STAND,
            &[(r289_item_id("cake"), 1)],
            &[],
            16,
            20,
            99,
            FightFacts {
                npcs: &[combat_npc(6, "Guard", 22, true, ARDY_CAKES_STAND)],
                local_in_combat: true,
                local_target_npc: Some(6),
            },
        );
        let stall_kill = ardy_fight_obs(
            ARDY_CAKES_STAND,
            &[(r289_item_id("cake"), 1)],
            &[],
            16,
            48,
            99,
            FightFacts {
                npcs: &[combat_npc(6, "Guard", 0, false, ARDY_CAKES_STAND)],
                local_in_combat: false,
                local_target_npc: None,
            },
        );
        let kill_first = [
            &stall_fight,
            &stall_kill,
            &pickpocketed,
            &deposited,
            &returned,
            &further,
        ];
        assert!(
            witness(CoreCase::ArdyThieverFight, &thiever_base, kill_first)
                .qualify()
                .is_ok()
        );
        // The Flee kite counts from Start too, even before the first coins.
        let mut fled_early = stall_fight.clone();
        fled_early.tile = Some(ARDY_FLEE_TILE);
        assert!(witness(
            CoreCase::ArdyThieverFight,
            &thiever_base,
            [
                &fled_early,
                &stall_kill,
                &pickpocketed,
                &deposited,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
        // A kill still has to be followed by coins and their deposit.
        assert!(witness(
            CoreCase::ArdyThieverFight,
            &thiever_base,
            [&stall_fight, &stall_kill]
        )
        .qualify()
        .is_err());
        // Coins from the dead Guard's drop, picked up with no Thieving XP, are
        // not a pickpocket: the bank cycle on them does not qualify.
        let mut looted = stall_kill.clone();
        looted.item_ids.insert(r289_item_id("coins"), 30);
        assert!(witness(
            CoreCase::ArdyThieverFight,
            &thiever_base,
            [
                &stall_fight,
                &stall_kill,
                &looted,
                &deposited,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
    }

    /// Camp/Fight option inject keys must be declared by the frozen card
    /// SETTINGS schema (or read via settings.* accessors). Matrix rows are not
    /// required for these four cells; matrix refresh is root-owned.
    #[test]
    #[ignore = "live: needs caller-provided frozen rs2b0t checkouts from RS2B0T_CATALOGS_ROOT"]
    fn camp_and_fight_option_injects_match_frozen_card_schemas() {
        let Some(_roots) = frozen_catalog_roots() else {
            return;
        };
        for (name, card, path_tail) in [
            (
                "chaos_druid_tower",
                "ChaosDruidKiller",
                "src/bot/scripts/ChaosDruidKiller/ChaosDruidKiller.ts",
            ),
            (
                "chaos_druid_yanille",
                "ChaosDruidKiller",
                "src/bot/scripts/ChaosDruidKiller/ChaosDruidKiller.ts",
            ),
            (
                "ardy_cakes_fight",
                "ArdyCakes",
                "src/bot/scripts/ArdyCakes/ArdyCakes.ts",
            ),
            (
                "ardy_thiever_fight",
                "ArdyThiever",
                "src/bot/scripts/ArdyThiever/ArdyThiever.ts",
            ),
        ] {
            let case = CoreCase::parse(name).expect("option branch registered");
            assert_eq!(case.card_name(), card);
            let scenario = scenario::get(name).expect("option scenario registered");
            let inject = scenario::settings_inject_map(scenario.settings.script_settings_inject)
                .unwrap_or_else(|| panic!("{name} injects no settings"));
            for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
                let path = frozen_catalog_root(commit)
                    .expect("frozen catalog roots checked")
                    .join(path_tail);
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("{name}: read {}: {error}", path.display()));
                let declared = declared_source_settings(&source);
                assert!(
                    !declared.is_empty(),
                    "{name}: {card} at {commit} declares no SETTINGS schema"
                );
                for id in inject.keys() {
                    assert!(
                        declared.contains(id),
                        "{name}: {card} at {commit} does not declare setting {id:?}"
                    );
                }
            }
        }
    }

    /// The audit's seeds and injections are proposals, not verified
    /// implementation: every injected setting has to be one the frozen card
    /// itself declares, carrying a value its own schema allows. An undeclared key
    /// or an out-of-range value must fail here instead of riding along into a
    /// LIVE cell.
    ///
    /// The declaration authority is the identity-checked card source, because
    /// some matrix schema rows are incomplete (RockCrab's r274/r289 rows omit
    /// `bankStrategy` and `solveClues`, which both frozen sources do declare).
    /// Matrix rows are used for the value checks they do carry.
    #[test]
    #[ignore = "live: needs caller-provided frozen rs2b0t checkouts from RS2B0T_CATALOGS_ROOT"]
    fn option_branch_injects_match_both_frozen_card_schemas() {
        let Some(_roots) = frozen_catalog_roots() else {
            return;
        };
        let matrix = support_matrix().unwrap();
        for (name, card) in [
            ("auto_fighter_range", "AutoFighter"),
            ("rock_crab_range", "RockCrab"),
            ("green_dragon_special", "GreenDragon"),
            ("green_dragon_potions", "GreenDragon"),
        ] {
            let case = CoreCase::parse(name).expect("option branch registered");
            assert_eq!(case.card_name(), card);
            let scenario = scenario::get(name).expect("option scenario registered");
            let inject = scenario::settings_inject_map(scenario.settings.script_settings_inject)
                .unwrap_or_else(|| panic!("{name} injects no settings"));
            for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
                let root = frozen_catalog_root(commit).expect("frozen catalog roots checked");
                let catalog = catalog_ledger(&matrix, commit).unwrap();
                verify_registry_identity(&root, catalog).unwrap();
                for revision in [274_u16, 289_u16] {
                    let row = ledger_card(&matrix, commit, revision, case)
                        .unwrap_or_else(|error| panic!("{name}: {error}"));
                    let path = verify_source_identity(&root, &row)
                        .unwrap_or_else(|error| panic!("{name}: {error}"));
                    let source = std::fs::read_to_string(&path)
                        .unwrap_or_else(|error| panic!("{name}: read {}: {error}", path.display()));
                    let declared = declared_source_settings(&source);
                    assert!(
                        !declared.is_empty(),
                        "{name}: {card} at {commit} r{revision} declares no SETTINGS schema"
                    );
                    for (id, value) in &inject {
                        assert!(
                            declared.contains(id),
                            "{name}: {card} at {commit} r{revision} does not declare setting {id:?}"
                        );
                        let setting = row
                            .settings_and_behavior_branches
                            .iter()
                            .find(|setting| setting.id == *id);
                        if let Some(setting) = setting {
                            assert_declared_value(name, card, commit, revision, id, value, setting);
                        }
                    }
                }
            }
        }
    }

    /// Bank-cell observation helper: the shared combat shape plus the trip's
    /// bank session fields (open/loaded/generation).
    fn bank_obs(
        case: CoreCase,
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        xp: &[(&str, i32)],
        fight: FightFacts<'_>,
        session: BankSession,
    ) -> Observation {
        let FightFacts {
            npcs,
            local_in_combat,
            local_target_npc,
        } = fight;
        let BankSession { generation, open } = session;
        assert!(
            combat_bank_spec(case).is_some(),
            "{case:?} declares a bank spec"
        );
        let levels = [
            ("attack", COMBAT_ATTACK_LEVEL),
            ("strength", COMBAT_ATTACK_LEVEL),
            ("hitpoints", COMBAT_ATTACK_LEVEL),
            ("thieving", 5),
            ("agility", 1),
        ];
        let mut observation = combat_obs(
            tile,
            item_ids,
            xp,
            &levels,
            npcs,
            local_in_combat,
            local_target_npc,
        );
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.bank_open = open;
        observation.bank_loaded = open;
        observation.bank_generation = generation;
        observation
    }

    #[test]
    fn combat_bank_restock_requires_same_session_pack_gain_and_loaded_bank_decrease() {
        if !api::test_support::game_data_available() {
            return;
        }
        let case = CoreCase::GreenDragonBankPrepared;
        let spec = combat_spec(case).expect("prepared GreenDragon combat spec");
        let bank = combat_bank_spec(case).expect("prepared GreenDragon bank spec");

        let observe_candidate = |baseline_bank: &[(i32, i32)],
                                 candidate_food: i32,
                                 candidate_bank_food: i32,
                                 candidate_generation: u64,
                                 candidate_loaded: bool| {
            // The live baseline deliberately has no loaded bank rows even
            // though the native seed has stocked the server-side bank.
            let baseline = bank_obs(
                case,
                GREEN_DRAGON_FIELD,
                &[(r289_item_id("lobster"), GREEN_DRAGON_BANK_PREPARED_FOOD)],
                baseline_bank,
                &[("strength", 0)],
                FightFacts {
                    npcs: &[],
                    local_in_combat: false,
                    local_target_npc: None,
                },
                BankSession {
                    generation: 0,
                    open: false,
                },
            );
            let deposited = bank_obs(
                case,
                GREEN_DRAGON_BANK,
                &[(r289_item_id("lobster"), 25)],
                &[
                    (r289_item_id("lobster"), 40),
                    (r289_item_id("dragon_bones"), 1),
                    (r289_item_id("dragonhide_green"), 2),
                ],
                &[("strength", 40)],
                FightFacts {
                    npcs: &[],
                    local_in_combat: false,
                    local_target_npc: None,
                },
                BankSession {
                    generation: 1,
                    open: true,
                },
            );
            let mut candidate = bank_obs(
                case,
                GREEN_DRAGON_BANK,
                &[(r289_item_id("lobster"), candidate_food)],
                &[
                    (r289_item_id("lobster"), candidate_bank_food),
                    (r289_item_id("dragon_bones"), 1),
                    (r289_item_id("dragonhide_green"), 2),
                ],
                &[("strength", 40)],
                FightFacts {
                    npcs: &[],
                    local_in_combat: false,
                    local_target_npc: None,
                },
                BankSession {
                    generation: candidate_generation,
                    open: true,
                },
            );
            candidate.bank_loaded = candidate_loaded;

            let mut cycle = CombatBankCycle::default();
            cycle.observe(spec, bank, &baseline, &deposited);
            assert!(
                cycle.banked.is_some(),
                "fresh loaded deposit is captured first"
            );
            cycle.observe(spec, bank, &baseline, &candidate);
            cycle
        };

        let hidden_seed = observe_candidate(&[], 27, 38, 1, true);
        assert!(
            hidden_seed.restocked,
            "a real withdrawal must qualify when the pre-Start bank was unloaded"
        );

        let loaded_baseline = observe_candidate(&[(r289_item_id("lobster"), 40)], 27, 38, 1, true);
        assert!(
            loaded_baseline.restocked,
            "the existing loaded-baseline withdrawal remains accepted"
        );

        assert!(
            !observe_candidate(&[], 27, 40, 1, true).restocked,
            "pack gain without a decrease from the captured bank stock is not a withdrawal"
        );
        assert!(
            !observe_candidate(&[], 25, 38, 1, true).restocked,
            "bank decrease without a pack gain is not a withdrawal"
        );
        assert!(
            !observe_candidate(&[], 27, 38, 2, true).restocked,
            "a later bank generation cannot prove the captured session's withdrawal"
        );
        assert!(
            !observe_candidate(&[], 27, 38, 1, false).restocked,
            "unloaded bank rows cannot prove a withdrawal"
        );
    }

    /// Every bank cell has to execute its card's own trip: the pack stock that
    /// belongs in the bank actually lands there, the card's restock line is met
    /// from that bank's own stock, the modal closes on a later session, the trip
    /// returns to the card's tile, and work resumes there. Seed-only banks,
    /// wrong-stand booths and dropped stages must all fail.
    #[test]
    fn bank_cells_require_their_own_deposit_restock_close_return_and_further_work() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(
                bank_cells_require_their_own_deposit_restock_close_return_and_further_work_checks,
            )
            .expect("spawn the bank checks")
            .join()
            .expect("bank checks");
    }

    fn bank_cells_require_their_own_deposit_restock_close_return_and_further_work_checks() {
        // --- auto_fighter_bank: `banking=Auto`, East Ardougne, trout restock.
        let case = CoreCase::parse("auto_fighter_bank").expect("bank case registered");
        assert_eq!(case.card_name(), "AutoFighter");
        let baseline = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[(r289_item_id("trout"), 20)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();
        // The class item has to be a looted Guard drop: seeded Bones fail the
        // baseline (mirrors moss_giant_bank's seeded bones).
        let mut seeded_loot = baseline.clone();
        seeded_loot.item_ids.insert(r289_item_id("bones"), 1);
        assert!(validate_case_baseline(case, &seeded_loot).is_err());
        let mut carried_weapon_only = baseline.clone();
        carried_weapon_only.equipment_ids.clear();
        assert!(validate_case_baseline(case, &carried_weapon_only).is_err());
        let mut short_food = baseline.clone();
        short_food
            .item_ids
            .insert(r289_item_id("trout"), AUTO_FIGHTER_FOOD - 1);
        assert!(validate_case_baseline(case, &short_food).is_err());

        let first = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[(r289_item_id("trout"), 20)],
            &[("strength", 12)],
            FightFacts {
                npcs: &[combat_npc(1, "Guard", 22, true, ARDY_THIEVER_STAND)],
                local_in_combat: true,
                local_target_npc: Some(1),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let defeat = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[(r289_item_id("trout"), 20)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[
                    combat_npc(1, "Guard", 0, false, ARDY_THIEVER_STAND),
                    combat_npc(2, "Guard", 20, true, ARDY_THIEVER_STAND),
                ],
                local_in_combat: true,
                local_target_npc: Some(2),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        // The kill's guaranteed Bones land in the pack: burial is off, the
        // class only exists because the script looted it, and
        // `bankAtLootSlots=1` ends the trip on it.
        let looted = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[
                (r289_item_id("trout"), AUTO_FIGHTER_FOOD),
                (r289_item_id("bones"), 1),
            ],
            &[(r289_item_id("trout"), 20)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let deposited = bank_obs(
            case,
            ARDOUGNE_EAST_BANK,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[(r289_item_id("trout"), 20), (r289_item_id("bones"), 1)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let restocked = bank_obs(
            case,
            ARDOUGNE_EAST_BANK,
            &[(r289_item_id("trout"), AUTO_FIGHTER_BANK_RESTOCK)],
            &[(r289_item_id("trout"), 18), (r289_item_id("bones"), 1)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let closed = bank_obs(
            case,
            ARDOUGNE_EAST_BANK,
            &[(r289_item_id("trout"), AUTO_FIGHTER_BANK_RESTOCK)],
            &[(r289_item_id("trout"), 18), (r289_item_id("bones"), 1)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let returned = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_BANK_RESTOCK)],
            &[(r289_item_id("trout"), 18), (r289_item_id("bones"), 1)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let further = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_BANK_RESTOCK)],
            &[(r289_item_id("trout"), 18), (r289_item_id("bones"), 1)],
            &[("strength", 60)],
            FightFacts {
                npcs: &[combat_npc(3, "Guard", 20, true, ARDY_THIEVER_STAND)],
                local_in_combat: true,
                local_target_npc: Some(3),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        // The live trip: looted Bones, fresh East Ardougne deposit, trout
        // restock, close, return and further Strength XP.
        let trip = witness(
            case,
            &baseline,
            [
                &first, &defeat, &looted, &deposited, &restocked, &closed, &returned, &further,
                &further,
            ],
        );
        if let Err(error) = trip.qualify() {
            panic!("looted Bones banked at East Ardougne must qualify: {error}");
        }
        // The bank never took the pack stock: no deposit, nothing to qualify.
        assert!(witness(
            case,
            &baseline,
            [&first, &defeat, &looted, &first, &defeat, &first, &defeat]
        )
        .qualify()
        .is_err());
        // A bank whose class stock appears without the pack ever holding one
        // has no kill-fed loot behind it and fails the core witness.
        let phantom_bank = bank_obs(
            case,
            ARDOUGNE_EAST_BANK,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[(r289_item_id("trout"), 20), (r289_item_id("bones"), 1)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &first,
                &defeat,
                &phantom_bank,
                &restocked,
                &closed,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
        // A bank that only ever opened (readiness/seed) fails: same pack loot,
        // no deposit move, no close, no return.
        let open_only = bank_obs(
            case,
            ARDOUGNE_EAST_BANK,
            &[
                (r289_item_id("trout"), AUTO_FIGHTER_FOOD),
                (r289_item_id("bones"), 1),
            ],
            &[(r289_item_id("trout"), 20)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [&first, &defeat, &looted, &open_only, &open_only]
        )
        .qualify()
        .is_err());
        // A loaded booth away from the card's own bank fails the cell.
        let wrong_bank = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("trout"), AUTO_FIGHTER_FOOD)],
            &[(r289_item_id("trout"), 20), (r289_item_id("bones"), 1)],
            &[("strength", 40)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &first,
                &defeat,
                &looted,
                &wrong_bank,
                &restocked,
                &closed,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
        // The return without further work is not a completed trip.
        assert!(witness(
            case,
            &baseline,
            [&first, &defeat, &looted, &deposited, &restocked, &closed, &returned]
        )
        .qualify()
        .is_err());
        // A Guard drop outside the card's injected `loot=[Bones]` is not the
        // trip's loot: looting and banking iron ore cannot stand in for it.
        let with_ore = |obs: &Observation| {
            let mut obs = obs.clone();
            if let Some(count) = obs.item_ids.remove(&r289_item_id("bones")) {
                obs.item_ids.insert(r289_item_id("iron_ore"), count);
            }
            if let Some(count) = obs.bank_ids.remove(&r289_item_id("bones")) {
                obs.bank_ids.insert(r289_item_id("iron_ore"), count);
            }
            obs
        };
        let ore_trip = [
            &first, &defeat, &looted, &deposited, &restocked, &closed, &returned, &further,
            &further,
        ]
        .map(with_ore);
        assert!(witness(case, &baseline, ore_trip.each_ref())
            .qualify()
            .is_err());

        // --- moss_giant_bank: food-gone trip end, Ardougne West, lobster restock.
        let case = CoreCase::parse("moss_giant_bank").expect("bank case registered");
        assert_eq!(case.card_name(), "MossGiant");
        let baseline = bank_obs(
            case,
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_BANK_FOOD)],
            &[(r289_item_id("lobster"), 24)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut seeded_loot = baseline.clone();
        seeded_loot.item_ids.insert(r289_item_id("big_bones"), 1);
        assert!(validate_case_baseline(case, &seeded_loot).is_err());
        let mut full_pack = baseline.clone();
        full_pack
            .item_ids
            .insert(r289_item_id("lobster"), MOSS_GIANT_FOOD + 1);
        assert!(validate_case_baseline(case, &full_pack).is_err());
        let mut foreign_stand = baseline.clone();
        foreign_stand.tile = Some(HILL_GIANT_PIT);
        assert!(validate_case_baseline(case, &foreign_stand).is_err());

        let first = bank_obs(
            case,
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_BANK_FOOD)],
            &[(r289_item_id("lobster"), 24)],
            &[("strength", 12)],
            FightFacts {
                npcs: &[combat_npc(4, "Moss giant", 22, true, MOSS_GIANT_SAFESPOT)],
                local_in_combat: true,
                local_target_npc: Some(4),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let bones_in_pack = bank_obs(
            case,
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("big_bones"), 1)],
            &[(r289_item_id("lobster"), 24)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[
                    combat_npc(4, "Moss giant", 0, false, MOSS_GIANT_SAFESPOT),
                    combat_npc(5, "Moss giant", 20, true, MOSS_GIANT_SAFESPOT),
                ],
                local_in_combat: true,
                local_target_npc: Some(5),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let deposited = bank_obs(
            case,
            MOSS_GIANT_BANK,
            &[],
            &[
                (r289_item_id("lobster"), 24),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let restocked = bank_obs(
            case,
            MOSS_GIANT_BANK,
            &[(r289_item_id("lobster"), MOSS_GIANT_BANK_RESTOCK)],
            &[(r289_item_id("lobster"), 4), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let closed = bank_obs(
            case,
            MOSS_GIANT_BANK,
            &[(r289_item_id("lobster"), MOSS_GIANT_BANK_RESTOCK)],
            &[(r289_item_id("lobster"), 4), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let returned = bank_obs(
            case,
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_BANK_RESTOCK)],
            &[(r289_item_id("lobster"), 4), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let further = bank_obs(
            case,
            MOSS_GIANT_SAFESPOT,
            &[(r289_item_id("lobster"), MOSS_GIANT_BANK_RESTOCK)],
            &[(r289_item_id("lobster"), 4), (r289_item_id("big_bones"), 1)],
            &[("strength", 68)],
            FightFacts {
                npcs: &[combat_npc(6, "Moss giant", 20, true, MOSS_GIANT_SAFESPOT)],
                local_in_combat: true,
                local_target_npc: Some(6),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &first,
                &bones_in_pack,
                &deposited,
                &restocked,
                &closed,
                &returned,
                &further,
                &further
            ]
        )
        .qualify()
        .is_ok());
        // A trip with no close/return is not the declared bank round trip.
        assert!(witness(
            case,
            &baseline,
            [&first, &bones_in_pack, &deposited, &restocked]
        )
        .qualify()
        .is_err());
        // Depositing without restocking the card's food line fails the cell.
        let loot_only_bank = bank_obs(
            case,
            MOSS_GIANT_BANK,
            &[],
            &[
                (r289_item_id("lobster"), 24),
                (r289_item_id("big_bones"), 1),
            ],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &first,
                &bones_in_pack,
                &deposited,
                &loot_only_bank,
                &closed,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());

        // --- hill_giant_bank: `lootSlots=1` trip end, Varrock West, trout restock.
        let case = CoreCase::parse("hill_giant_bank").expect("bank case registered");
        assert_eq!(case.card_name(), "HillGiant");
        let baseline = bank_obs(
            case,
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 12)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut no_key = baseline.clone();
        no_key.item_ids.remove(&r289_item_id("edgevilledungeonkey"));
        assert!(validate_case_baseline(case, &no_key).is_err());
        let mut note_holding = baseline.clone();
        note_holding
            .item_ids
            .insert(r289_item_id("cert_big_bones"), 1);
        assert!(validate_case_baseline(case, &note_holding).is_err());

        let first = bank_obs(
            case,
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 12)],
            &[("strength", 12)],
            FightFacts {
                npcs: &[combat_npc(7, "Giant", 22, true, HILL_GIANT_PIT)],
                local_in_combat: true,
                local_target_npc: Some(7),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let looted = bank_obs(
            case,
            HILL_GIANT_PIT,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("edgevilledungeonkey"), 1),
                (r289_item_id("big_bones"), 1),
            ],
            &[(r289_item_id("trout"), 12)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[
                    combat_npc(7, "Giant", 0, false, HILL_GIANT_PIT),
                    combat_npc(8, "Giant", 20, true, HILL_GIANT_PIT),
                ],
                local_in_combat: true,
                local_target_npc: Some(8),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let deposited = bank_obs(
            case,
            HILL_GIANT_BANK,
            &[
                (r289_item_id("trout"), HILL_GIANT_FOOD),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 12), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let restocked = bank_obs(
            case,
            HILL_GIANT_BANK,
            &[
                (
                    r289_item_id("trout"),
                    HILL_GIANT_FOOD + HILL_GIANT_BANK_RESTOCK,
                ),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 8), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let closed = bank_obs(
            case,
            HILL_GIANT_BANK,
            &[
                (
                    r289_item_id("trout"),
                    HILL_GIANT_FOOD + HILL_GIANT_BANK_RESTOCK,
                ),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 8), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let returned = bank_obs(
            case,
            HILL_GIANT_PIT,
            &[
                (
                    r289_item_id("trout"),
                    HILL_GIANT_FOOD + HILL_GIANT_BANK_RESTOCK,
                ),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 8), (r289_item_id("big_bones"), 1)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let further = bank_obs(
            case,
            HILL_GIANT_PIT,
            &[
                (
                    r289_item_id("trout"),
                    HILL_GIANT_FOOD + HILL_GIANT_BANK_RESTOCK,
                ),
                (r289_item_id("edgevilledungeonkey"), 1),
            ],
            &[(r289_item_id("trout"), 8), (r289_item_id("big_bones"), 1)],
            &[("strength", 68)],
            FightFacts {
                npcs: &[combat_npc(9, "Giant", 20, true, HILL_GIANT_PIT)],
                local_in_combat: true,
                local_target_npc: Some(9),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [&first, &looted, &deposited, &restocked, &closed, &returned, &further, &further]
        )
        .qualify()
        .is_ok());
        // A banked drop with no return to the pit is incomplete.
        assert!(witness(
            case,
            &baseline,
            [&first, &looted, &deposited, &restocked, &closed]
        )
        .qualify()
        .is_err());
        // Every pit spot is a legitimate return; a surface bank tile is not.
        let mut surface_return = returned;
        surface_return.tile = Some(HILL_GIANT_BANK);
        assert!(witness(
            case,
            &baseline,
            [
                &first,
                &looted,
                &deposited,
                &restocked,
                &closed,
                &surface_return,
                &surface_return
            ]
        )
        .qualify()
        .is_err());

        // --- chaos_druid_bank: `prepare-trip` end, Edgeville booth and trapdoor.
        let case = CoreCase::parse("chaos_druid_bank").expect("bank case registered");
        assert_eq!(case.card_name(), "ChaosDruidKiller");
        let baseline = bank_obs(
            case,
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut full_trip_food = baseline.clone();
        full_trip_food
            .item_ids
            .insert(r289_item_id("lobster"), CHAOS_DRUID_FOOD);
        assert!(validate_case_baseline(case, &full_trip_food).is_err());
        let mut seeded_herb = baseline.clone();
        seeded_herb
            .item_ids
            .insert(r289_item_id("unidentified_guam"), 1);
        assert!(validate_case_baseline(case, &seeded_herb).is_err());

        let deposited = bank_obs(
            case,
            CHAOS_DRUID_BANK,
            &[],
            &[(
                r289_item_id("lobster"),
                CHAOS_DRUID_FOOD + CHAOS_DRUID_BANK_FOOD,
            )],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let restocked = bank_obs(
            case,
            CHAOS_DRUID_BANK,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let closed = bank_obs(
            case,
            CHAOS_DRUID_BANK,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let returned = bank_obs(
            case,
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let first = bank_obs(
            case,
            CHAOS_DRUID_FIELD,
            &[(r289_item_id("lobster"), CHAOS_DRUID_FOOD)],
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[("strength", 12)],
            FightFacts {
                npcs: &[combat_npc(10, "Chaos druid", 22, true, CHAOS_DRUID_FIELD)],
                local_in_combat: true,
                local_target_npc: Some(10),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let looted = bank_obs(
            case,
            CHAOS_DRUID_FIELD,
            &[
                (r289_item_id("lobster"), CHAOS_DRUID_FOOD),
                (r289_item_id("unidentified_guam"), 1),
            ],
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[("strength", 44)],
            FightFacts {
                npcs: &[
                    combat_npc(10, "Chaos druid", 0, false, CHAOS_DRUID_FIELD),
                    combat_npc(11, "Chaos druid", 20, true, CHAOS_DRUID_FIELD),
                ],
                local_in_combat: true,
                local_target_npc: Some(11),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let further = bank_obs(
            case,
            CHAOS_DRUID_FIELD,
            &[
                (r289_item_id("lobster"), CHAOS_DRUID_FOOD),
                (r289_item_id("unidentified_guam"), 1),
            ],
            &[(r289_item_id("lobster"), CHAOS_DRUID_BANK_FOOD)],
            &[("strength", 68)],
            FightFacts {
                npcs: &[combat_npc(12, "Chaos druid", 20, true, CHAOS_DRUID_FIELD)],
                local_in_combat: true,
                local_target_npc: Some(12),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [&deposited, &restocked, &closed, &returned, &first, &looted, &further, &further]
        )
        .qualify()
        .is_ok());
        // Depositing the pack but never withdrawing the food back fails.
        let no_restock = bank_obs(
            case,
            CHAOS_DRUID_BANK,
            &[],
            &[(
                r289_item_id("lobster"),
                CHAOS_DRUID_FOOD + CHAOS_DRUID_BANK_FOOD,
            )],
            &[("strength", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &deposited,
                &no_restock,
                &closed,
                &returned,
                &first,
                &looted,
                &further,
                &further
            ]
        )
        .qualify()
        .is_err());

        // --- ardy_fighter_bank: `bankStrategy=Loot count` PeriodicBank.
        let case = CoreCase::parse("ardy_fighter_bank").expect("bank case registered");
        assert_eq!(case.card_name(), "ArdyFighter");
        let baseline = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[],
            &[],
            &[("strength", 0), ("thieving", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut seeded_cake = baseline.clone();
        seeded_cake.item_ids.insert(r289_item_id("cake"), 1);
        assert!(validate_case_baseline(case, &seeded_cake).is_err());
        // A pre-Start Guard drop would fire `bankEveryItems=1` without a
        // kill-fed pickup.
        let mut seeded_loot = baseline.clone();
        seeded_loot.item_ids.insert(r289_item_id("iron_ore"), 1);
        assert!(validate_case_baseline(case, &seeded_loot).is_err());
        let mut seeded_rune = baseline.clone();
        seeded_rune.item_ids.insert(r289_item_id("bloodrune"), 1);
        assert!(validate_case_baseline(case, &seeded_rune).is_err());
        let mut low_thieving = baseline.clone();
        low_thieving.levels.insert("thieving".into(), 4);
        assert!(validate_case_baseline(case, &low_thieving).is_err());
        let mut no_weapon = baseline.clone();
        no_weapon.equipment_ids.clear();
        assert!(validate_case_baseline(case, &no_weapon).is_err());

        let stolen = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 4)],
            &[],
            &[("strength", 0), ("thieving", 60)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let first = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 4)],
            &[],
            &[("strength", 12), ("thieving", 60)],
            FightFacts {
                npcs: &[combat_npc(13, "Guard", 22, true, ARDY_THIEVER_STAND)],
                local_in_combat: true,
                local_target_npc: Some(13),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let looted = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 4), (r289_item_id("steel_arrow"), 5)],
            &[],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[
                    combat_npc(13, "Guard", 0, false, ARDY_THIEVER_STAND),
                    combat_npc(14, "Guard", 20, true, ARDY_THIEVER_STAND),
                ],
                local_in_combat: true,
                local_target_npc: Some(14),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let deposited = bank_obs(
            case,
            ARDY_BANK,
            &[(r289_item_id("cake"), 4)],
            &[(r289_item_id("steel_arrow"), 5)],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        let closed = bank_obs(
            case,
            ARDY_BANK,
            &[(r289_item_id("cake"), 4)],
            &[(r289_item_id("steel_arrow"), 5)],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let returned = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 4)],
            &[(r289_item_id("steel_arrow"), 5)],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        let further = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 4)],
            &[(r289_item_id("steel_arrow"), 5)],
            &[("strength", 68), ("thieving", 60)],
            FightFacts {
                npcs: &[combat_npc(15, "Guard", 20, true, ARDY_THIEVER_STAND)],
                local_in_combat: true,
                local_target_npc: Some(15),
            },
            BankSession {
                generation: 6,
                open: false,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [&stolen, &first, &looted, &deposited, &closed, &returned, &further, &further]
        )
        .qualify()
        .is_ok());
        // The stall steal alone (no Guard kill, no trip) is the Flee/Off core,
        // not this bank cell.
        assert!(
            witness(case, &baseline, [&stolen, &stolen, &stolen, &stolen])
                .qualify()
                .is_err()
        );
        // A deposit that never closes and returns is not the declared trip.
        assert!(witness(
            case,
            &baseline,
            [&stolen, &first, &looted, &deposited, &deposited]
        )
        .qualify()
        .is_err());
        // Loot left in the pack (no deposit move) fails even with a close.
        let no_deposit = bank_obs(
            case,
            ARDY_BANK,
            &[(r289_item_id("cake"), 4), (r289_item_id("steel_arrow"), 5)],
            &[],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &stolen,
                &first,
                &looted,
                &no_deposit,
                &closed,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
        // A bank whose class stock appears without the pack ever holding one
        // has no kill-fed loot behind it and fails the core witness.
        let defeat = bank_obs(
            case,
            ARDY_THIEVER_STAND,
            &[(r289_item_id("cake"), 4)],
            &[],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[
                    combat_npc(13, "Guard", 0, false, ARDY_THIEVER_STAND),
                    combat_npc(14, "Guard", 20, true, ARDY_THIEVER_STAND),
                ],
                local_in_combat: true,
                local_target_npc: Some(14),
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        let phantom_bank = bank_obs(
            case,
            ARDY_BANK,
            &[(r289_item_id("cake"), 4)],
            &[(r289_item_id("steel_arrow"), 5)],
            &[("strength", 44), ("thieving", 60)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 5,
                open: true,
            },
        );
        assert!(witness(
            case,
            &baseline,
            [
                &stolen,
                &first,
                &defeat,
                &phantom_bank,
                &closed,
                &returned,
                &further
            ]
        )
        .qualify()
        .is_err());
    }

    /// Bank-cell inject keys and values must be declared by their own frozen
    /// card (schema key or `settings.*` accessor).
    #[test]
    #[ignore = "live: needs caller-provided frozen rs2b0t checkouts from RS2B0T_CATALOGS_ROOT"]
    fn bank_cell_injects_match_frozen_card_schemas() {
        let Some(_roots) = frozen_catalog_roots() else {
            return;
        };
        for (name, card, path_tail) in [
            (
                "auto_fighter_bank",
                "AutoFighter",
                "src/bot/scripts/AutoFighter/AutoFighter.ts",
            ),
            (
                "moss_giant_bank",
                "MossGiant",
                "src/bot/scripts/MossGiant/MossGiant.ts",
            ),
            (
                "hill_giant_bank",
                "HillGiant",
                "src/bot/scripts/HillGiant/HillGiant.ts",
            ),
            (
                "chaos_druid_bank",
                "ChaosDruidKiller",
                "src/bot/scripts/ChaosDruidKiller/ChaosDruidKiller.ts",
            ),
            (
                "ardy_fighter_bank",
                "ArdyFighter",
                "src/bot/scripts/ArdyFighter/ArdyFighter.ts",
            ),
            (
                "green_dragon_bank",
                "GreenDragon",
                "src/bot/scripts/GreenDragon/GreenDragon.ts",
            ),
            (
                "green_dragon_tele",
                "GreenDragon",
                "src/bot/scripts/GreenDragon/GreenDragon.ts",
            ),
            (
                "fire_giant_approach",
                "FireGiant",
                "src/bot/scripts/FireGiant/FireGiant.ts",
            ),
            (
                "fire_giant_bank",
                "FireGiant",
                "src/bot/scripts/FireGiant/FireGiant.ts",
            ),
        ] {
            let case = CoreCase::parse(name).expect("bank case registered");
            assert_eq!(case.card_name(), card);
            let scenario = scenario::get(name).expect("bank scenario registered");
            let inject = scenario::settings_inject_map(scenario.settings.script_settings_inject)
                .unwrap_or_else(|| panic!("{name} injects no settings"));
            for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
                let path = frozen_catalog_root(commit)
                    .expect("frozen catalog roots checked")
                    .join(path_tail);
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("{name}: read {}: {error}", path.display()));
                let declared = declared_source_settings(&source);
                assert!(
                    !declared.is_empty(),
                    "{name}: {card} at {commit} declares no SETTINGS schema"
                );
                for id in inject.keys() {
                    assert!(
                        declared.contains(id),
                        "{name}: {card} at {commit} does not declare setting {id:?}"
                    );
                }
                // Settings.list only accepts a JSON array; a CSV string falls
                // back to AutoFighter's DEFAULT_LOOT (gems+clue), which Guards
                // cannot feed. merge_bag must keep the injected Bones list.
                if name == "auto_fighter_bank" {
                    let schema = script_js::settings_schema_from_source(&source);
                    let loot = schema
                        .iter()
                        .find(|setting| setting.id == "loot")
                        .unwrap_or_else(|| panic!("{name}: {card} schema has no loot setting"));
                    assert_eq!(
                        loot.ty, "string[]",
                        "{name}: {card} at {commit} loot must be string[] so Settings.list reads the inject"
                    );
                    let bag = script::merge_bag(&schema, &Map::new(), Some(&inject));
                    assert_eq!(
                        bag.get("loot"),
                        Some(&json!(["Bones"])),
                        "{name}: {card} at {commit} must deliver the injected Bones loot array, not DEFAULT_LOOT"
                    );
                    assert_eq!(
                        bag.get("buryBones"),
                        Some(&json!(false)),
                        "{name}: {card} at {commit} must keep looted Bones for the deposit"
                    );
                }
            }
        }
    }

    #[test]
    fn hazard_camp_cells_require_source_trips_and_refuse_seed_only_paths() {
        if !api::test_support::game_data_available() {
            return;
        }
        let levels = [
            ("attack", COMBAT_ATTACK_LEVEL),
            ("strength", COMBAT_ATTACK_LEVEL),
            ("hitpoints", COMBAT_ATTACK_LEVEL),
        ];

        // --- green_dragon_tele (the prepared fixture): Varrock Magic XP +
        // land, then Edgeville restock. A south-walk booth without the
        // teleport cannot qualify.
        let case = CoreCase::parse("green_dragon_tele").expect("green tele registered");
        assert_eq!(case.card_name(), "GreenDragon");
        let mut baseline = bank_obs(
            case,
            GREEN_DRAGON_FIELD,
            &[
                (r289_item_id("lawrune"), VARROCK_TELE_LAW),
                (r289_item_id("airrune"), VARROCK_TELE_AIR),
                (r289_item_id("firerune"), VARROCK_TELE_FIRE),
            ],
            &[(r289_item_id("lobster"), 24)],
            &[("strength", 0), ("magic", 0)],
            FightFacts {
                npcs: &[],
                local_in_combat: false,
                local_target_npc: None,
            },
            BankSession {
                generation: 0,
                open: false,
            },
        );
        baseline.equipment_ids.clear();
        for id in [
            r289_item_id("rune_chainbody"),
            r289_item_id("rune_platelegs"),
            r289_item_id("rune_full_helm"),
            r289_item_id("rune_scimitar"),
            r289_item_id("antidragonbreathshield"),
        ] {
            baseline.equipment_ids.insert(id, 1);
        }
        for stat in ["attack", "strength", "defence", "hitpoints"] {
            baseline.levels.insert(stat.into(), 99);
        }
        baseline.effective_levels.insert("hitpoints".into(), 70);
        baseline.levels.insert("magic".into(), VARROCK_TELE_MAGIC);
        baseline
            .effective_levels
            .insert("magic".into(), VARROCK_TELE_MAGIC);
        validate_case_baseline(case, &baseline).unwrap();
        let mut no_magic = baseline.clone();
        no_magic.levels.insert("magic".into(), 1);
        no_magic.effective_levels.insert("magic".into(), 1);
        assert!(validate_case_baseline(case, &no_magic).is_err());

        let landed = {
            let mut o = baseline.clone();
            o.tile = Some(VARROCK_TELE_LAND);
            o.xp.insert("magic".into(), 35);
            o
        };
        let deposited = {
            let mut o = landed.clone();
            o.tile = Some(GREEN_DRAGON_BANK);
            o.bank_open = true;
            o.bank_loaded = true;
            o.bank_generation = 4;
            o
        };
        let restocked = {
            let mut o = deposited.clone();
            o.item_ids
                .insert(r289_item_id("lobster"), GREEN_DRAGON_BANK_RESTOCK);
            o.bank_ids.insert(r289_item_id("lobster"), 16);
            o
        };
        let closed = {
            let mut o = restocked.clone();
            o.bank_open = false;
            o.bank_loaded = false;
            o.bank_generation = 5;
            o
        };
        let returned = {
            let mut o = closed.clone();
            o.tile = Some(GREEN_DRAGON_FIELD);
            o
        };
        let further = {
            let mut o = returned.clone();
            o.xp.insert("strength".into(), 12);
            o
        };
        assert!(witness(
            case,
            &baseline,
            [&landed, &deposited, &restocked, &closed, &returned, &further]
        )
        .qualify()
        .is_ok());
        let flee = {
            let mut o = deposited;
            o.tile = Some(GREEN_DRAGON_BANK);
            o.xp.insert("magic".into(), 0);
            o
        };
        assert!(witness(
            case,
            &baseline,
            [&flee, &restocked, &closed, &returned, &further]
        )
        .qualify()
        .is_err());

        // --- fire_giant_approach: raft Start, then z>=9000 and Strength XP.
        let case = CoreCase::parse("fire_giant_approach").expect("approach registered");
        assert_eq!(case.card_name(), "FireGiant");
        let raft = combat_obs(
            FIRE_GIANT_RAFT,
            &[
                (r289_item_id("lobster"), FIRE_GIANT_FOOD),
                (r289_item_id("glarials_amulet_waterfall_quest"), 1),
                (r289_item_id("rope"), 1),
            ],
            &[("strength", 0)],
            &levels,
            &[],
            false,
            None,
        );
        validate_case_baseline(case, &raft).unwrap();
        let mut in_room = raft.clone();
        in_room.tile = Some(FIRE_GIANT_ROOM);
        assert!(validate_case_baseline(case, &in_room).is_err());
        let entered = {
            let mut o = raft.clone();
            o.tile = Some(FIRE_GIANT_ROOM);
            o
        };
        let xp = {
            let mut o = entered.clone();
            o.xp.insert("strength".into(), 18);
            o
        };
        assert!(witness(case, &raft, [&entered, &xp]).qualify().is_ok());
        assert!(witness(case, &raft, [&entered]).qualify().is_err());
        assert!(witness(case, &in_room, [&xp]).qualify().is_err());
    }

    /// The identifiers a frozen card actually reads as settings: the keys of its
    /// own `SETTINGS` schema plus the keys it pulls through `this.settings.<kind>`
    /// accessors, because a card can read a key it never lists in the schema
    /// (RockCrab's PeriodicBank strategy reads `bankStrategy`). Only four-space
    /// schema keys count: deeper lines are the members of a nested setting object,
    /// and a spread (the loadout schema) is not a setting id.
    fn declared_source_settings(source: &str) -> BTreeSet<String> {
        let start = source
            .find(": SettingsSchema = {")
            .expect("card declares a SETTINGS schema");
        let rest = &source[start..];
        let end = rest.find("\n};").expect("SETTINGS schema terminates");
        let mut declared = rest[..end]
            .lines()
            .filter_map(|line| {
                let key = line.strip_prefix("    ")?;
                if key.starts_with(' ') {
                    return None;
                }
                let (id, _) = key.split_once(':')?;
                let id = id.trim();
                (!id.is_empty()
                    && id
                        .chars()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == '_'))
                .then(|| id.to_string())
            })
            .collect::<BTreeSet<_>>();
        for accessor in ["str", "num", "bool", "list", "strList", "tile"] {
            let needle = format!("settings.{accessor}('");
            for (index, _) in source.match_indices(&needle) {
                let rest = &source[index + needle.len()..];
                if let Some((key, _)) = rest.split_once('\'') {
                    if !key.is_empty() && key.len() < 64 {
                        declared.insert(key.to_string());
                    }
                }
            }
        }
        declared
    }

    fn assert_declared_value(
        name: &str,
        card: &str,
        commit: &str,
        revision: u16,
        id: &str,
        value: &Value,
        setting: &DeclaredSetting,
    ) {
        let context = format!("{name}: {card} {id} at {commit} r{revision}");
        match value {
            Value::String(text) => {
                assert_eq!(setting.kind, "string", "{context}: declared type");
                if !setting.options.is_empty() {
                    assert!(
                        setting
                            .options
                            .iter()
                            .any(|option| option.as_str() == Some(text.as_str())),
                        "{context}: {text:?} is not one of {:?}",
                        setting.options
                    );
                }
            }
            Value::Number(number) => {
                assert_eq!(setting.kind, "number", "{context}: declared type");
                let actual = number.as_f64().unwrap_or(f64::NAN);
                let bound = |value: &Option<Value>| match value {
                    Some(Value::Number(number)) => number.as_f64(),
                    Some(Value::String(text)) => text.parse::<f64>().ok(),
                    _ => None,
                };
                if let Some(min) = bound(&setting.min) {
                    assert!(
                        actual >= min,
                        "{context}: {actual} below declared min {min}"
                    );
                }
                if let Some(max) = bound(&setting.max) {
                    assert!(
                        actual <= max,
                        "{context}: {actual} above declared max {max}"
                    );
                }
            }
            Value::Bool(_) => assert_eq!(setting.kind, "boolean", "{context}: declared type"),
            Value::Array(items) => {
                assert!(
                    setting.kind == "string[]" || setting.kind == "list",
                    "{context}: declared type"
                );
                for item in items {
                    let text = item.as_str().unwrap_or_else(|| {
                        panic!("{context}: array item {item:?} is not a string")
                    });
                    if !setting.options.is_empty() {
                        assert!(
                            setting
                                .options
                                .iter()
                                .any(|option| option.as_str() == Some(text)),
                            "{context}: {text:?} is not one of {:?}",
                            setting.options
                        );
                    }
                }
            }
            other => panic!("{context}: unsupported injected value {other:?}"),
        }
    }

    /// ClimbingBoots: the hut baseline is exact (zero carried and banked boots,
    /// the ready-to-buy trip money, no stray runes) and neither cell can
    /// qualify from a seed, a bare boots gain, the wrong branch, unordered
    /// teleport evidence, a leftover bank, a 1-of-N deposit, or a partial cycle.
    #[test]
    fn climbing_boots_cells_require_the_real_purchase_and_the_selected_branch() {
        if !api::test_support::game_data_available() {
            return;
        }
        let walk = CoreCase::parse("climbing_boots").unwrap();
        let teleport = CoreCase::parse("climbing_boots_teleport").unwrap();
        assert_eq!(walk.card_name(), "ClimbingBoots");
        assert_eq!(teleport.card_name(), "ClimbingBoots");

        let walk_baseline = noncombat_obs(
            TENZING_HUT_DOOR,
            &[(r289_item_id("coins"), CLIMBING_BOOTS_WALK_PACK_COINS)],
            &[(r289_item_id("coins"), 2 * CLIMBING_BOOTS_WALK_PACK_COINS)],
            &[],
            &[],
            &[],
        );
        validate_case_baseline(walk, &walk_baseline).unwrap();
        let mut seeded_boots = walk_baseline.clone();
        seeded_boots
            .item_ids
            .insert(r289_item_id("death_climbingboots"), 1);
        assert!(validate_case_baseline(walk, &seeded_boots).is_err());
        let mut short_money = walk_baseline.clone();
        short_money.item_ids.insert(
            r289_item_id("coins"),
            CLIMBING_BOOTS_WALK_PACK_COINS - CLIMBING_BOOTS_PAIR_COINS,
        );
        assert!(
            validate_case_baseline(walk, &short_money).is_err(),
            "a pre-bought pair's money must not pass as the ready-to-buy trip"
        );
        let mut stray_runes = walk_baseline.clone();
        stray_runes.item_ids.insert(r289_item_id("lawrune"), 1);
        assert!(validate_case_baseline(walk, &stray_runes).is_err());
        let mut leftover_bank = walk_baseline.clone();
        leftover_bank
            .bank_ids
            .insert(r289_item_id("death_climbingboots"), 5);
        assert!(
            validate_case_baseline(walk, &leftover_bank).is_err(),
            "pre-existing banked boots 3105 must not pass as a clean Start"
        );

        let tele_baseline = noncombat_obs(
            TENZING_HUT_DOOR,
            &[
                (r289_item_id("coins"), CLIMBING_BOOTS_TELE_PACK_COINS),
                (r289_item_id("lawrune"), 1),
                (r289_item_id("airrune"), 3),
                (r289_item_id("waterrune"), 1),
            ],
            &[(r289_item_id("coins"), 2 * CLIMBING_BOOTS_TELE_PACK_COINS)],
            &[],
            &[],
            &[("magic", FALADOR_TELE_MAGIC)],
        );
        validate_case_baseline(teleport, &tele_baseline).unwrap();
        let mut walk_money = tele_baseline.clone();
        walk_money
            .item_ids
            .insert(r289_item_id("coins"), CLIMBING_BOOTS_WALK_PACK_COINS);
        assert!(
            validate_case_baseline(teleport, &walk_money).is_err(),
            "the walking cell's 28-pair money is not the teleport cell trip"
        );
        let mut low_magic = tele_baseline.clone();
        low_magic
            .levels
            .insert("magic".into(), FALADOR_TELE_MAGIC - 1);
        assert!(
            validate_case_baseline(teleport, &low_magic).is_err(),
            "below Magic 37 the frozen script walks, so the cell is not ready"
        );

        // A boots gain with no framed Tenzing and no sherpa line is a seed
        // artefact, never a purchase: both are needed for the honest smoke.
        let tenzing = combat_npc(1, "Tenzing", 10, false, TENZING_INSIDE);
        let bought = climbing_boots_bought(&walk_baseline, 28);
        assert!(witness(walk, &walk_baseline, [&bought]).qualify().is_err());
        let mut evidenced = bought;
        evidenced.npc_facts = vec![tenzing.clone()];
        evidenced.chat = vec![(0, "Tenzing has given you some Climbing boots.".into())];
        let smoke = witness(walk, &walk_baseline, [&evidenced]);
        assert!(
            smoke.cycles.climbing_boots_cycle.purchase_smoke(),
            "purchase plus Tenzing/dialogue evidence is the smoke"
        );
        assert!(
            smoke.qualify().is_err(),
            "a purchase alone must never qualify as the full cycle"
        );

        // Walk cell: buy (first pair then the peak pack), walk to Falador
        // West, open an empty boot bank, deposit the earned quantity, restock,
        // reopen, buy.
        let walk_frames = climbing_boots_frames(&walk_baseline, &tenzing, 28, false);
        let walk_ok = witness(walk, &walk_baseline, walk_frames.iter());
        assert_eq!(walk_ok.cycles.climbing_boots_cycle.bought_pairs, 1);
        assert_eq!(walk_ok.cycles.climbing_boots_cycle.earned_boots, 28);
        assert_eq!(
            walk_ok.cycles.climbing_boots_cycle.boot_bank_empty,
            Some(true)
        );
        assert!(walk_ok.cycles.climbing_boots_cycle.cast.is_none());
        assert!(walk_ok.qualify().is_ok());
        // A partial cycle (no departure/further) fails closed.
        assert!(witness(
            walk,
            &walk_baseline,
            walk_frames[..walk_frames.len() - 2].iter()
        )
        .qualify()
        .is_err());
        // The teleport cell must show the real post-purchase cast: walking frames fail.
        assert!(witness(teleport, &tele_baseline, walk_frames.iter())
            .qualify()
            .is_err());
        let tele_frames = climbing_boots_frames(&tele_baseline, &tenzing, 25, true);
        let tele_ok = witness(teleport, &tele_baseline, tele_frames.iter());
        assert_eq!(tele_ok.cycles.climbing_boots_cycle.bought_pairs, 1);
        assert_eq!(tele_ok.cycles.climbing_boots_cycle.earned_boots, 25);
        assert!(tele_ok.cycles.climbing_boots_cycle.cast.is_some());
        assert_eq!(
            tele_ok
                .cycles
                .climbing_boots_cycle
                .cast
                .as_ref()
                .unwrap()
                .item_id(r289_item_id("death_climbingboots")),
            25
        );
        assert!(tele_ok.qualify().is_ok());

        // Accepted teleport baseline: a pre-purchase Falador-shaped cast plus
        // a later walk-home must not qualify. The unordered helper used to
        // emit that cast first and still PASS.
        let early_cast = climbing_boots_cast(&tele_baseline);
        let mut pre_purchase_cast = vec![early_cast.clone()];
        let mut later_walk = climbing_boots_frames(&tele_baseline, &tenzing, 25, false);
        // Preserve the consumed resources and XP from the early cast through
        // the purchase and walk. Walking through the landing area later is
        // not another cast, even when carrying the purchased pack.
        for frame in &mut later_walk {
            frame
                .xp
                .insert("magic".into(), early_cast.skill_xp("magic"));
            for id in [
                r289_item_id("lawrune"),
                r289_item_id("airrune"),
                r289_item_id("waterrune"),
            ] {
                frame.item_ids.insert(id, early_cast.item_id(id));
            }
        }
        let mut walking_through_landing = later_walk[2].clone();
        walking_through_landing.tile = Some(FALADOR_TELE_LAND);
        later_walk.insert(3, walking_through_landing);
        pre_purchase_cast.extend(later_walk);
        let pre_cast = witness(teleport, &tele_baseline, pre_purchase_cast.iter());
        assert!(
            pre_cast.cycles.climbing_boots_cycle.cast.is_none(),
            "a pre-purchase landing must not latch the return cast"
        );
        assert!(pre_cast.qualify().is_err());

        // 1-of-N deposit against the peak pack fails.
        let mut partial_deposit = climbing_boots_frames(&walk_baseline, &tenzing, 28, false);
        let deposit_at = partial_deposit.len() - 4;
        partial_deposit[deposit_at]
            .item_ids
            .insert(r289_item_id("death_climbingboots"), 27);
        partial_deposit[deposit_at]
            .bank_ids
            .insert(r289_item_id("death_climbingboots"), 1);
        assert!(witness(walk, &walk_baseline, partial_deposit.iter())
            .qualify()
            .is_err());

        // First loaded bank already holding leftover boots fails even if the
        // earned pack is later added on top.
        let mut leftover_deposit = climbing_boots_frames(&walk_baseline, &tenzing, 28, false);
        let opened_at = leftover_deposit.len() - 5;
        leftover_deposit[opened_at]
            .bank_ids
            .insert(r289_item_id("death_climbingboots"), 5);
        leftover_deposit[opened_at + 1]
            .bank_ids
            .insert(r289_item_id("death_climbingboots"), 33);
        leftover_deposit[opened_at + 1]
            .item_ids
            .insert(r289_item_id("death_climbingboots"), 0);
        let leftover = witness(walk, &walk_baseline, leftover_deposit.iter());
        assert_eq!(
            leftover.cycles.climbing_boots_cycle.boot_bank_empty,
            Some(false)
        );
        assert!(leftover.qualify().is_err());
    }

    /// The real cast frame the teleport cell must witness: magic XP, the
    /// whole Law/Air/Water cost, and the Falador landing. Built from the
    /// purchased pack so the carried boots survive the cast.
    fn climbing_boots_cast(from: &Observation) -> Observation {
        let mut cast = from.clone();
        cast.tile = Some(FALADOR_TELE_LAND);
        cast.xp.insert("magic".into(), from.skill_xp("magic") + 50);
        for id in [
            r289_item_id("lawrune"),
            r289_item_id("airrune"),
            r289_item_id("waterrune"),
        ] {
            cast.item_ids.insert(id, from.item_id(id) - 1);
        }
        cast
    }

    /// The purchase frame: boots up, exactly 12 coins a pair gone.
    fn climbing_boots_bought(baseline: &Observation, pairs: i32) -> Observation {
        let mut bought = baseline.clone();
        bought
            .item_ids
            .insert(r289_item_id("death_climbingboots"), pairs);
        bought.item_ids.insert(
            r289_item_id("coins"),
            baseline.item_id(r289_item_id("coins")) - pairs * CLIMBING_BOOTS_PAIR_COINS,
        );
        bought
    }

    /// Chronological full-cycle frames matching the frozen script: framed
    /// Tenzing, first-pair purchase, peak pack, optional post-purchase return
    /// cast, bank return still carrying the pack, empty boot-bank open, full
    /// deposit, coin restock, later departure, further purchase.
    fn climbing_boots_frames(
        baseline: &Observation,
        tenzing: &BoundedNpc,
        pairs: i32,
        cast: bool,
    ) -> Vec<Observation> {
        let coins = baseline.item_id(r289_item_id("coins"));
        let mut framed = baseline.clone();
        framed.npc_facts = vec![tenzing.clone()];
        let mut first = climbing_boots_bought(baseline, 1);
        first.npc_facts = vec![tenzing.clone()];
        first.chat = vec![(0, "Tenzing has given you some Climbing boots.".into())];
        let mut pack = climbing_boots_bought(baseline, pairs);
        pack.npc_facts = vec![tenzing.clone()];
        pack.chat = first.chat.clone();
        let mut frames = vec![framed, first, pack.clone()];
        let mut carrying = pack;
        if cast {
            carrying = climbing_boots_cast(&carrying);
            frames.push(carrying.clone());
        }
        let mut returned = carrying;
        returned.tile = Some(FALADOR_WEST_BANK);
        returned.bank_open = false;
        returned.bank_loaded = false;
        returned.bank_generation = 1;
        let mut opened = returned.clone();
        opened.bank_open = true;
        opened.bank_loaded = true;
        opened.bank_ids.remove(&r289_item_id("death_climbingboots"));
        let mut deposited = opened.clone();
        deposited
            .item_ids
            .insert(r289_item_id("death_climbingboots"), 0);
        deposited
            .bank_ids
            .insert(r289_item_id("death_climbingboots"), pairs);
        let mut restocked = deposited.clone();
        restocked.item_ids.insert(r289_item_id("coins"), coins);
        restocked.bank_ids.insert(r289_item_id("coins"), coins);
        let mut departed = restocked.clone();
        departed.bank_open = false;
        departed.bank_loaded = false;
        departed.bank_generation = 2;
        departed.tile = Some(TENZING_HUT_DOOR);
        let mut further = departed.clone();
        further
            .item_ids
            .insert(r289_item_id("death_climbingboots"), 1);
        further
            .item_ids
            .insert(r289_item_id("coins"), coins - CLIMBING_BOOTS_PAIR_COINS);
        further.tile = Some(TENZING_HUT_DOOR);
        frames.extend([returned, opened, deposited, restocked, departed, further]);
        frames
    }

    fn noncombat_obs(
        tile: (i32, i32, i32),
        item_ids: &[(i32, i32)],
        bank_ids: &[(i32, i32)],
        equipment_ids: &[(i32, i32)],
        xp: &[(&str, i32)],
        levels: &[(&str, i32)],
    ) -> Observation {
        let mut observation = observation(&[], xp, &[]);
        observation.tile = Some(tile);
        observation.item_ids = item_ids.iter().copied().collect();
        observation.bank_ids = bank_ids.iter().copied().collect();
        observation.equipment_ids = equipment_ids.iter().copied().collect();
        for (name, level) in levels {
            observation.levels.insert((*name).into(), *level);
        }
        observation
    }

    fn shop_row(id: i32, count: i32) -> BoundedShopItem {
        BoundedShopItem { id, count }
    }

    /// Production ShopBuyout frames: first detected buy is 5, earned peak is 27.
    /// Same-tick later packets carry purchase, first loaded bank, deposit, and
    /// funding. `top_up` then overwrites the deposit-frame Retained latch.
    fn shop_buyout_trace(baseline: &Observation) -> ShopBuyoutTrace {
        let mut opened = baseline.clone();
        opened.shop_open = true;
        opened.main_modal = SHOPMAIN;
        opened.shop_stock = vec![shop_row(r289_item_id("vial_empty"), 30)];
        opened.item_ids.insert(r289_item_id("coins"), 2000);
        opened.tick = 11;

        let mut bought = opened.clone();
        bought.shop_stock[0].count = 25;
        bought.item_ids.insert(r289_item_id("vial_empty"), 5);
        bought.item_ids.insert(r289_item_id("coins"), 1900);

        let mut peak = bought.clone();
        peak.tick = 12;
        peak.shop_stock[0].count = 3;
        peak.item_ids.insert(r289_item_id("vial_empty"), 27);
        peak.item_ids.insert(r289_item_id("coins"), 1460);

        let mut loaded = peak.clone();
        loaded.tick = 13;
        loaded.shop_open = false;
        loaded.main_modal = -1;
        loaded.shop_stock.clear();
        loaded.tile = Some(ARDOUGNE_EAST_BANK);
        loaded.bank_open = true;
        loaded.bank_loaded = true;
        loaded.bank_generation = 1;
        loaded.bank_ids.insert(r289_item_id("coins"), 18000);

        let mut deposited = loaded.clone();
        deposited.item_ids.remove(&r289_item_id("vial_empty"));
        deposited.bank_ids.insert(r289_item_id("vial_empty"), 27);

        let mut top_up = deposited.clone();
        top_up.item_ids.insert(r289_item_id("coins"), 3460);
        top_up.bank_ids.insert(r289_item_id("coins"), 16000);

        let mut closed = top_up.clone();
        closed.bank_open = false;
        closed.bank_loaded = false;
        closed.bank_generation = 2;

        let mut returned = closed.clone();
        returned.tick = 14;
        returned.tile = Some(AEMAD_STAND);

        let mut reopened = returned.clone();
        reopened.tick = 15;
        reopened.shop_open = true;
        reopened.main_modal = SHOPMAIN;
        reopened.shop_stock = vec![shop_row(r289_item_id("vial_empty"), 30)];

        let mut further = reopened.clone();
        further.tick = 16;
        further.shop_stock[0].count = 29;
        further.item_ids.insert(r289_item_id("vial_empty"), 1);
        further.item_ids.insert(r289_item_id("coins"), 3440);

        ShopBuyoutTrace {
            opened,
            bought,
            peak,
            loaded,
            deposited,
            top_up,
            closed,
            returned,
            reopened,
            further,
        }
    }

    struct ShopBuyoutTrace {
        opened: Observation,
        bought: Observation,
        peak: Observation,
        loaded: Observation,
        deposited: Observation,
        top_up: Observation,
        closed: Observation,
        returned: Observation,
        reopened: Observation,
        further: Observation,
    }

    impl ShopBuyoutTrace {
        fn top_up_cycle(&self) -> [&Observation; 10] {
            [
                &self.opened,
                &self.bought,
                &self.peak,
                &self.loaded,
                &self.deposited,
                &self.top_up,
                &self.closed,
                &self.returned,
                &self.reopened,
                &self.further,
            ]
        }
    }

    /// ShopBuyout observer: peak earned load vs first loaded bank, same-tick
    /// later packets, retained-on-deposit vs real TopUp, and stage-proving
    /// negatives. Independent of the noncombat mega-test Firemaker failure.
    #[test]
    fn shop_buyout_cycle_requires_peak_earned_load_and_same_tick_progress() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(shop_buyout_cycle_requires_peak_earned_load_and_same_tick_progress_checks)
            .expect("spawn the shop buyout checks")
            .join()
            .expect("shop buyout checks");
    }

    fn shop_buyout_cycle_requires_peak_earned_load_and_same_tick_progress_checks() {
        let case = CoreCase::parse("shop_buyout").unwrap();
        assert_eq!(case.card_name(), "ShopBuyout");
        let baseline = noncombat_obs(AEMAD_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(case, &baseline).unwrap();
        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("vial_empty"), 1);
        assert!(validate_case_baseline(case, &seeded).is_err());

        let frames = shop_buyout_trace(&baseline);

        let top_up = witness(case, &baseline, frames.top_up_cycle());
        assert_eq!(top_up.cycles.shop_buyout_cycle.earned_quantity, 27);
        assert_eq!(top_up.cycles.shop_buyout_cycle.trip_bank_product, Some(0));
        assert_eq!(
            top_up.cycles.shop_buyout_cycle.bought_id,
            Some(r289_item_id("vial_empty"))
        );
        assert_eq!(
            top_up.cycles.shop_buyout_cycle.funding,
            Some(ShopFunding::TopUp {
                carried_before: 1460,
                carried_after: 3460,
                bank_before: 18000,
                bank_after: 16000,
            })
        );
        top_up.qualify().unwrap();

        let mut retained_further = frames.further.clone();
        retained_further
            .item_ids
            .insert(r289_item_id("coins"), 1440);
        let mut retained_closed = frames.deposited.clone();
        retained_closed.bank_open = false;
        retained_closed.bank_loaded = false;
        retained_closed.bank_generation = 2;
        let mut retained_returned = retained_closed.clone();
        retained_returned.tick = 14;
        retained_returned.tile = Some(AEMAD_STAND);
        let mut retained_reopened = frames.reopened.clone();
        retained_reopened
            .item_ids
            .insert(r289_item_id("coins"), 1460);
        retained_further.shop_stock = retained_reopened.shop_stock.clone();
        retained_further.shop_stock[0].count = 29;
        let retained = witness(
            case,
            &baseline,
            [
                &frames.opened,
                &frames.bought,
                &frames.peak,
                &frames.loaded,
                &frames.deposited,
                &retained_closed,
                &retained_returned,
                &retained_reopened,
                &retained_further,
            ],
        );
        assert_eq!(
            retained.cycles.shop_buyout_cycle.funding,
            Some(ShopFunding::Retained {
                carried_coins: 1460
            })
        );
        retained.qualify().unwrap();

        // Sold-out SKU is absence while another posted row keeps the shop open.
        let mut sold_opened = frames.opened.clone();
        sold_opened.shop_stock = vec![
            shop_row(r289_item_id("vial_empty"), 5),
            shop_row(r289_item_id("airrune"), 8),
        ];
        let mut sold_bought = sold_opened.clone();
        sold_bought.shop_stock = vec![shop_row(r289_item_id("airrune"), 8)];
        sold_bought.item_ids.insert(r289_item_id("vial_empty"), 5);
        sold_bought.item_ids.insert(r289_item_id("coins"), 1900);
        let sold = witness(case, &baseline, [&sold_opened, &sold_bought]);
        assert_eq!(
            sold.cycles.shop_buyout_cycle.bought_id,
            Some(r289_item_id("vial_empty"))
        );
        assert_eq!(sold.cycles.shop_buyout_cycle.earned_quantity, 5);
        assert!(sold.qualify().is_err());

        let mut backwards = frames.bought.clone();
        backwards.tick = frames.opened.tick - 1;
        let backwards_w = witness(case, &baseline, [&frames.opened, &backwards]);
        assert!(backwards_w.cycles.shop_buyout_cycle.opened.is_some());
        assert!(
            backwards_w.cycles.shop_buyout_cycle.bought.is_none(),
            "a backwards tick must not latch purchase"
        );

        let mut closed_purchase = frames.bought.clone();
        closed_purchase.shop_open = false;
        closed_purchase.main_modal = -1;
        closed_purchase.shop_stock.clear();
        let closed_w = witness(case, &baseline, [&frames.opened, &closed_purchase]);
        assert!(
            closed_w.cycles.shop_buyout_cycle.bought.is_none(),
            "a closed shop must not latch purchase"
        );

        let mut wrong_location = frames.bought.clone();
        wrong_location.tile = Some(VARROCK_EAST_BANK);
        let wrong_w = witness(case, &baseline, [&frames.opened, &wrong_location]);
        assert!(
            wrong_w.cycles.shop_buyout_cycle.bought.is_none(),
            "a purchase off the shop stand must not latch"
        );

        let mut queued = frames.opened.clone();
        queued.tick = 12;
        let queued_w = witness(case, &baseline, [&frames.opened, &queued]);
        assert!(
            queued_w.cycles.shop_buyout_cycle.bought.is_none(),
            "no-delta shop replay must not manufacture a purchase"
        );

        // first 5, peak 27, only 5 deposited. Later frames keep bank 5 so a
        // first-delta deposit rule would still let the rest of the cycle pass.
        let mut partial = frames.deposited.clone();
        partial.bank_ids.insert(r289_item_id("vial_empty"), 5);
        let mut partial_top_up = frames.top_up.clone();
        partial_top_up
            .bank_ids
            .insert(r289_item_id("vial_empty"), 5);
        let mut partial_closed = frames.closed.clone();
        partial_closed
            .bank_ids
            .insert(r289_item_id("vial_empty"), 5);
        let mut partial_returned = frames.returned.clone();
        partial_returned
            .bank_ids
            .insert(r289_item_id("vial_empty"), 5);
        let mut partial_reopened = frames.reopened.clone();
        partial_reopened
            .bank_ids
            .insert(r289_item_id("vial_empty"), 5);
        let mut partial_further = frames.further.clone();
        partial_further
            .bank_ids
            .insert(r289_item_id("vial_empty"), 5);
        let partial_w = witness(
            case,
            &baseline,
            [
                &frames.opened,
                &frames.bought,
                &frames.peak,
                &frames.loaded,
                &partial,
                &partial_top_up,
                &partial_closed,
                &partial_returned,
                &partial_reopened,
                &partial_further,
            ],
        );
        assert_eq!(partial_w.cycles.shop_buyout_cycle.earned_quantity, 27);
        assert!(
            partial_w.cycles.shop_buyout_cycle.deposited.is_none(),
            "banking the first 5 of a 27 peak must not qualify deposit"
        );
        assert!(partial_w.qualify().is_err());

        // First loaded bank already holds leftover stock; +5 is not the peak.
        let mut preseed_loaded = frames.loaded.clone();
        preseed_loaded
            .bank_ids
            .insert(r289_item_id("vial_empty"), 100);
        let mut preseed_deposited = frames.deposited.clone();
        preseed_deposited
            .bank_ids
            .insert(r289_item_id("vial_empty"), 105);
        let preseed_w = witness(
            case,
            &baseline,
            [
                &frames.opened,
                &frames.bought,
                &frames.peak,
                &preseed_loaded,
                &preseed_deposited,
                &frames.top_up,
                &frames.closed,
                &frames.returned,
                &frames.reopened,
                &frames.further,
            ],
        );
        assert_eq!(
            preseed_w.cycles.shop_buyout_cycle.trip_bank_product,
            Some(100)
        );
        assert!(
            preseed_w.cycles.shop_buyout_cycle.deposited.is_none(),
            "a preseeded bank plus first-delta deposit must not cover peak load"
        );
        assert!(preseed_w.qualify().is_err());

        // First loaded bank already empty-pack: no pre-deposit baseline.
        let miss_w = witness(
            case,
            &baseline,
            [
                &frames.opened,
                &frames.bought,
                &frames.peak,
                &frames.deposited,
                &frames.top_up,
                &frames.closed,
                &frames.returned,
                &frames.reopened,
                &frames.further,
            ],
        );
        assert_eq!(miss_w.cycles.shop_buyout_cycle.trip_bank_product, None);
        assert!(
            miss_w.cycles.shop_buyout_cycle.deposited.is_none(),
            "an already-empty pack on first loaded bank must fail closed"
        );
        assert!(miss_w.qualify().is_err());

        let mut stale = frames.bought.clone();
        stale.tick = frames.reopened.tick + 1;
        let stale_w = witness(
            case,
            &baseline,
            [
                &frames.opened,
                &frames.bought,
                &frames.peak,
                &frames.loaded,
                &frames.deposited,
                &frames.top_up,
                &frames.closed,
                &frames.returned,
                &frames.reopened,
                &stale,
            ],
        );
        assert!(stale_w.cycles.shop_buyout_cycle.reopened.is_some());
        assert!(
            !stale_w.cycles.shop_buyout_cycle.further,
            "replaying the first purchase must not count as further"
        );
        assert!(stale_w.qualify().is_err());

        let mut no_delta = frames.reopened.clone();
        no_delta.tick = frames.reopened.tick + 1;
        let no_delta_w = witness(
            case,
            &baseline,
            [
                &frames.opened,
                &frames.bought,
                &frames.peak,
                &frames.loaded,
                &frames.deposited,
                &frames.top_up,
                &frames.closed,
                &frames.returned,
                &frames.reopened,
                &no_delta,
            ],
        );
        assert!(
            !no_delta_w.cycles.shop_buyout_cycle.further,
            "a later identical shop frame must not manufacture further"
        );
        assert!(no_delta_w.qualify().is_err());

        let aubury = CoreCase::parse("shop_buyout_aubury").unwrap();
        let aemad = noncombat_obs(AEMAD_STAND, &[], &[], &[], &[], &[]);
        assert!(validate_case_baseline(aubury, &aemad).is_err());
        let aubury_ok = noncombat_obs(AUBURY_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(aubury, &aubury_ok).unwrap();

        let lowe = CoreCase::parse("shop_buyout_lowe").unwrap();
        assert!(validate_case_baseline(lowe, &aubury_ok).is_err());
        let lowe_ok = noncombat_obs(LOWE_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(lowe, &lowe_ok).unwrap();

        let hickton = CoreCase::parse("shop_buyout_hickton").unwrap();
        assert!(validate_case_baseline(hickton, &lowe_ok).is_err());
        let hickton_ok = noncombat_obs(HICKTON_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(hickton, &hickton_ok).unwrap();

        let harry = CoreCase::parse("shop_buyout_harry").unwrap();
        assert!(validate_case_baseline(harry, &hickton_ok).is_err());
        let harry_ok = noncombat_obs(HARRY_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(harry, &harry_ok).unwrap();

        let betty = CoreCase::parse("shop_buyout_betty").unwrap();
        assert!(validate_case_baseline(betty, &harry_ok).is_err());
        let betty_ok = noncombat_obs(BETTY_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(betty, &betty_ok).unwrap();

        let gerrant = CoreCase::parse("shop_buyout_gerrant").unwrap();
        assert!(validate_case_baseline(gerrant, &betty_ok).is_err());
        let gerrant_ok = noncombat_obs(GERRANT_STAND, &[], &[], &[], &[], &[]);
        validate_case_baseline(gerrant, &gerrant_ok).unwrap();
    }

    #[test]
    fn noncombat_core_cells_require_source_cycles_and_refuse_seed_only_paths() {
        if !api::test_support::game_data_available() {
            return;
        }
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(noncombat_core_cells_require_source_cycles_and_refuse_seed_only_paths_checks)
            .expect("spawn the noncombat checks")
            .join()
            .expect("noncombat checks");
    }

    fn noncombat_core_cells_require_source_cycles_and_refuse_seed_only_paths_checks() {
        // aio_teleport: Magic XP + Varrock land + law spend, then bank restock
        // and a further tele. Walking or a seeded land without XP fails.
        let case = CoreCase::parse("aio_teleport").unwrap();
        assert_eq!(case.card_name(), "AIO Teleport");
        let baseline = noncombat_obs(
            LUMBRIDGE_BANK,
            &[(r289_item_id("lawrune"), 2), (r289_item_id("firerune"), 20)],
            &[],
            &[(r289_item_id("staff_of_air"), 1)],
            &[("magic", 0)],
            &[("magic", VARROCK_TELE_MAGIC)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut already = baseline.clone();
        already.tile = Some(VARROCK_TELE_LAND);
        assert!(validate_case_baseline(case, &already).is_err());
        let mut teleported = baseline.clone();
        teleported.tile = Some(VARROCK_TELE_LAND);
        teleported.xp.insert("magic".into(), 35);
        teleported.item_ids.insert(r289_item_id("lawrune"), 1);
        let mut deposited = teleported.clone();
        deposited.tile = Some(VARROCK_EAST_BANK);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.bank_ids.insert(r289_item_id("lawrune"), 200);
        deposited.item_ids.insert(r289_item_id("lawrune"), 0);
        let mut restocked = deposited.clone();
        restocked.item_ids.insert(r289_item_id("lawrune"), 20);
        restocked.bank_ids.insert(r289_item_id("lawrune"), 180);
        let mut closed = restocked.clone();
        closed.bank_open = false;
        closed.bank_loaded = false;
        closed.bank_generation = 2;
        let mut further = closed.clone();
        further.xp.insert("magic".into(), 70);
        further.item_ids.insert(r289_item_id("lawrune"), 19);
        assert!(witness(
            case,
            &baseline,
            [&teleported, &deposited, &restocked, &closed, &further]
        )
        .qualify()
        .is_ok());
        let mut walked = baseline.clone();
        walked.tile = Some(VARROCK_TELE_LAND);
        assert!(witness(case, &baseline, [&walked]).qualify().is_err());
        assert!(witness(case, &baseline, [&teleported, &closed])
            .qualify()
            .is_err());

        // aio_teleport_falador: Falador land + packed Air, not already there.
        let case = CoreCase::parse("aio_teleport_falador").unwrap();
        let baseline = noncombat_obs(
            LUMBRIDGE_BANK,
            &[(r289_item_id("lawrune"), 2), (r289_item_id("airrune"), 20)],
            &[],
            &[(r289_item_id("staff_of_water"), 1)],
            &[("magic", 0)],
            &[("magic", FALADOR_TELE_MAGIC)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut already = baseline.clone();
        already.tile = Some(FALADOR_TELE_LAND);
        assert!(validate_case_baseline(case, &already).is_err());
        let mut no_air = baseline;
        no_air.item_ids.remove(&r289_item_id("airrune"));
        assert!(validate_case_baseline(case, &no_air).is_err());

        // aio_teleport_no_staff: covering air staff must not satisfy Air.
        let case = CoreCase::parse("aio_teleport_no_staff").unwrap();
        let baseline = noncombat_obs(
            LUMBRIDGE_BANK,
            &[
                (r289_item_id("lawrune"), 2),
                (r289_item_id("airrune"), 20),
                (r289_item_id("firerune"), 20),
            ],
            &[],
            &[],
            &[("magic", 0)],
            &[("magic", VARROCK_TELE_MAGIC)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut staffed = baseline;
        staffed
            .equipment_ids
            .insert(r289_item_id("staff_of_air"), 1);
        assert!(validate_case_baseline(case, &staffed).is_err());

        // shop_buyout cycle/baseline assertions live in
        // shop_buyout_cycle_requires_peak_earned_load_and_same_tick_progress.

        // smithing_bot: anvil panel row, not chat make.
        let case = CoreCase::parse("smithing_bot").unwrap();
        assert_eq!(case.card_name(), "SmithingBot");
        let baseline = noncombat_obs(
            VARROCK_WEST_BANK,
            &[],
            &[],
            &[],
            &[("smithing", 0)],
            &[("smithing", 1)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("bronze_dagger"), 1);
        assert!(validate_case_baseline(case, &seeded).is_err());
        let mut panel = baseline.clone();
        panel.tile = Some(VARROCK_ANVIL);
        panel.item_ids.insert(r289_item_id("bronze_bar"), 5);
        panel.item_ids.insert(r289_item_id("hammer"), 1);
        panel.main_make_ids.insert(r289_item_id("bronze_dagger"));
        let mut produced = panel.clone();
        produced.item_ids.insert(r289_item_id("bronze_dagger"), 1);
        produced.item_ids.insert(r289_item_id("bronze_bar"), 4);
        produced.xp.insert("smithing".into(), 12);
        let mut deposited = produced.clone();
        deposited.tile = Some(VARROCK_WEST_BANK);
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.item_ids.remove(&r289_item_id("bronze_dagger"));
        deposited.item_ids.remove(&r289_item_id("bronze_bar"));
        deposited.bank_ids.insert(r289_item_id("bronze_dagger"), 1);
        deposited.bank_ids.insert(r289_item_id("bronze_bar"), 23);
        let mut restocked = deposited.clone();
        restocked.item_ids.insert(r289_item_id("bronze_bar"), 5);
        restocked.bank_ids.insert(r289_item_id("bronze_bar"), 18);
        let mut returned = restocked.clone();
        returned.bank_open = false;
        returned.bank_loaded = false;
        returned.bank_generation = 2;
        returned.tile = Some(VARROCK_ANVIL);
        let mut further = returned.clone();
        further.item_ids.insert(r289_item_id("bronze_dagger"), 1);
        further.item_ids.insert(r289_item_id("bronze_bar"), 4);
        further.xp.insert("smithing".into(), 24);
        assert!(witness(
            case,
            &baseline,
            [&panel, &produced, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_ok());
        let mut chat_only = produced.clone();
        chat_only.main_make_ids.clear();
        assert!(witness(case, &baseline, [&chat_only, &deposited, &further])
            .qualify()
            .is_err());

        let case = CoreCase::parse("smithing_bot_platebody").unwrap();
        let low = noncombat_obs(
            VARROCK_WEST_BANK,
            &[],
            &[],
            &[],
            &[("smithing", 0)],
            &[("smithing", 1)],
        );
        assert!(validate_case_baseline(case, &low).is_err());
        let ready = noncombat_obs(
            VARROCK_WEST_BANK,
            &[],
            &[],
            &[],
            &[("smithing", 0)],
            &[("smithing", BRONZE_PLATEBODY_SMITHING)],
        );
        validate_case_baseline(case, &ready).unwrap();

        // leather_crafter: selected 2311/8636 interface.
        let case = CoreCase::parse("leather_crafter").unwrap();
        assert_eq!(case.card_name(), "LeatherCrafter");
        let baseline = noncombat_obs(
            AL_KHARID_BANK,
            &[],
            &[],
            &[],
            &[("crafting", 0)],
            &[("crafting", 1)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut seeded = baseline.clone();
        seeded.item_ids.insert(r289_item_id("leather_gloves"), 1);
        assert!(validate_case_baseline(case, &seeded).is_err());
        let mut iface = baseline.clone();
        iface.item_ids.insert(r289_item_id("leather"), 5);
        iface.item_ids.insert(r289_item_id("needle"), 1);
        iface.item_ids.insert(r289_item_id("thread"), 10);
        iface.main_modal = LEATHER_IF;
        iface.widget_ids.insert(LEATHER_GLOVES_MAKE10);
        let mut produced = iface.clone();
        produced.item_ids.insert(r289_item_id("leather_gloves"), 5);
        produced.item_ids.insert(r289_item_id("leather"), 0);
        produced.xp.insert("crafting".into(), 13);
        let mut deposited = produced.clone();
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.item_ids.remove(&r289_item_id("leather_gloves"));
        deposited.bank_ids.insert(r289_item_id("leather_gloves"), 5);
        deposited.bank_ids.insert(r289_item_id("leather"), 23);
        let mut restocked = deposited.clone();
        restocked.item_ids.insert(r289_item_id("leather"), 5);
        restocked.bank_ids.insert(r289_item_id("leather"), 18);
        let mut returned = restocked.clone();
        returned.bank_open = false;
        returned.bank_loaded = false;
        returned.bank_generation = 2;
        let mut further = returned.clone();
        further.item_ids.insert(r289_item_id("leather_gloves"), 1);
        further.xp.insert("crafting".into(), 26);
        assert!(witness(
            case,
            &baseline,
            [&iface, &produced, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_ok());
        let mut no_if = produced.clone();
        no_if.main_modal = -1;
        no_if.widget_ids.clear();
        assert!(witness(
            case,
            &baseline,
            [&no_if, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        // leather_crafter_hard_body: no-modal burst; 2311 fails this cell.
        let case = CoreCase::parse("leather_crafter_hard_body").unwrap();
        let baseline = noncombat_obs(
            AL_KHARID_BANK,
            &[],
            &[],
            &[],
            &[("crafting", 0)],
            &[("crafting", HARD_LEATHER_CRAFTING)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut withdrawn = baseline.clone();
        withdrawn.item_ids.insert(r289_item_id("hard_leather"), 5);
        withdrawn.item_ids.insert(r289_item_id("needle"), 1);
        withdrawn.item_ids.insert(r289_item_id("thread"), 10);
        let mut produced = withdrawn.clone();
        produced
            .item_ids
            .insert(r289_item_id("hardleather_body"), 5);
        produced.item_ids.insert(r289_item_id("hard_leather"), 0);
        produced.xp.insert("crafting".into(), 35);
        let mut deposited = produced.clone();
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.item_ids.remove(&r289_item_id("hardleather_body"));
        deposited
            .bank_ids
            .insert(r289_item_id("hardleather_body"), 5);
        deposited.bank_ids.insert(r289_item_id("hard_leather"), 23);
        let mut restocked = deposited.clone();
        restocked.item_ids.insert(r289_item_id("hard_leather"), 5);
        restocked.bank_ids.insert(r289_item_id("hard_leather"), 18);
        let mut returned = restocked.clone();
        returned.bank_open = false;
        returned.bank_loaded = false;
        returned.bank_generation = 2;
        let mut further = returned.clone();
        further.item_ids.insert(r289_item_id("hardleather_body"), 1);
        further.xp.insert("crafting".into(), 70);
        assert!(witness(
            case,
            &baseline,
            [&withdrawn, &produced, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_ok());
        let mut via_if = withdrawn.clone();
        via_if.main_modal = LEATHER_IF;
        via_if.widget_ids.insert(LEATHER_GLOVES_MAKE10);
        assert!(witness(
            case,
            &baseline,
            [&via_if, &produced, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_err());

        // firemaker: Fire loc in posted AABB, not walking the bank tile.
        let case = CoreCase::parse("firemaker").unwrap();
        assert_eq!(case.card_name(), "Firemaker");
        let baseline = noncombat_obs(
            VARROCK_EAST_BANK,
            &[],
            &[],
            &[],
            &[("firemaking", 0)],
            &[("firemaking", 1)],
        );
        validate_case_baseline(case, &baseline).unwrap();
        let mut seeded_fire = baseline.clone();
        seeded_fire.loc_facts.push(BoundedLoc {
            id: 1,
            x: 3236,
            z: 3420,
            level: 0,
            name: Some("Fire".into()),
            open: false,
        });
        assert!(validate_case_baseline(case, &seeded_fire).is_err());
        let mut withdrawn = baseline.clone();
        withdrawn.item_ids.insert(r289_item_id("logs"), 5);
        withdrawn.item_ids.insert(r289_item_id("tinderbox"), 1);
        let mut lit = withdrawn.clone();
        lit.item_ids.insert(r289_item_id("logs"), 4);
        lit.xp.insert("firemaking".into(), 40);
        lit.loc_facts.push(BoundedLoc {
            id: 1,
            x: 3236,
            z: 3420,
            level: 0,
            name: Some("Fire".into()),
            open: false,
        });
        let mut deposited = lit.clone();
        deposited.bank_open = true;
        deposited.bank_loaded = true;
        deposited.bank_generation = 1;
        deposited.item_ids.insert(r289_item_id("logs"), 0);
        deposited.bank_ids.insert(r289_item_id("logs"), 23);
        let mut restocked = deposited.clone();
        restocked.item_ids.insert(r289_item_id("logs"), 5);
        restocked.bank_ids.insert(r289_item_id("logs"), 18);
        let mut returned = restocked.clone();
        returned.bank_open = false;
        returned.bank_loaded = false;
        returned.bank_generation = 2;
        let mut further = returned.clone();
        further.xp.insert("firemaking".into(), 80);
        further.item_ids.insert(r289_item_id("logs"), 4);
        further.tick = returned.tick + 1;
        assert!(witness(
            case,
            &baseline,
            [&withdrawn, &lit, &deposited, &restocked, &returned, &further]
        )
        .qualify()
        .is_ok());
        let mut walked = withdrawn.clone();
        walked.xp.insert("firemaking".into(), 40);
        walked.item_ids.insert(r289_item_id("logs"), 4);
        let mut walked_deposited = walked.clone();
        walked_deposited.bank_open = true;
        walked_deposited.bank_loaded = true;
        walked_deposited.bank_generation = 1;
        walked_deposited.item_ids.insert(r289_item_id("logs"), 0);
        walked_deposited.bank_ids.insert(r289_item_id("logs"), 23);
        let mut walked_restocked = walked_deposited.clone();
        walked_restocked.item_ids.insert(r289_item_id("logs"), 5);
        walked_restocked.bank_ids.insert(r289_item_id("logs"), 18);
        let mut walked_returned = walked_restocked.clone();
        walked_returned.bank_open = false;
        walked_returned.bank_loaded = false;
        walked_returned.bank_generation = 2;
        let mut walked_further = walked_returned.clone();
        walked_further.xp.insert("firemaking".into(), 80);
        walked_further.item_ids.insert(r289_item_id("logs"), 4);
        assert!(witness(
            case,
            &baseline,
            [
                &withdrawn,
                &walked,
                &walked_deposited,
                &walked_restocked,
                &walked_returned,
                &walked_further
            ]
        )
        .qualify()
        .is_err());

        let case = CoreCase::parse("firemaker_oak").unwrap();
        let low = noncombat_obs(
            VARROCK_EAST_BANK,
            &[],
            &[],
            &[],
            &[("firemaking", 0)],
            &[("firemaking", 1)],
        );
        assert!(validate_case_baseline(case, &low).is_err());
        let ready = noncombat_obs(
            VARROCK_EAST_BANK,
            &[],
            &[],
            &[],
            &[("firemaking", 0)],
            &[("firemaking", OAK_FIREMAKING)],
        );
        validate_case_baseline(case, &ready).unwrap();
    }

    #[test]
    #[ignore = "live: needs caller-provided frozen rs2b0t checkouts from RS2B0T_CATALOGS_ROOT"]
    fn noncombat_core_injects_match_frozen_card_schemas() {
        let Some(_roots) = frozen_catalog_roots() else {
            return;
        };
        for (name, card, path_tail) in [
            (
                "aio_teleport",
                "AIO Teleport",
                "src/bot/scripts/AIOTeleport/AIOTeleport.ts",
            ),
            (
                "aio_teleport_falador",
                "AIO Teleport",
                "src/bot/scripts/AIOTeleport/AIOTeleport.ts",
            ),
            (
                "aio_teleport_no_staff",
                "AIO Teleport",
                "src/bot/scripts/AIOTeleport/AIOTeleport.ts",
            ),
            (
                "shop_buyout",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "shop_buyout_aubury",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "shop_buyout_lowe",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "shop_buyout_hickton",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "shop_buyout_harry",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "shop_buyout_betty",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "shop_buyout_gerrant",
                "ShopBuyout",
                "src/bot/scripts/ShopBuyout/ShopBuyout.ts",
            ),
            (
                "smithing_bot",
                "SmithingBot",
                "src/bot/scripts/SmithingBot/SmithingBot.ts",
            ),
            (
                "smithing_bot_platebody",
                "SmithingBot",
                "src/bot/scripts/SmithingBot/SmithingBot.ts",
            ),
            (
                "leather_crafter",
                "LeatherCrafter",
                "src/bot/scripts/LeatherCrafter/LeatherCrafter.ts",
            ),
            (
                "leather_crafter_hard_body",
                "LeatherCrafter",
                "src/bot/scripts/LeatherCrafter/LeatherCrafter.ts",
            ),
            (
                "firemaker",
                "Firemaker",
                "src/bot/scripts/Firemaker/Firemaker.ts",
            ),
            (
                "firemaker_oak",
                "Firemaker",
                "src/bot/scripts/Firemaker/Firemaker.ts",
            ),
        ] {
            let case = CoreCase::parse(name).expect("noncombat case registered");
            assert_eq!(case.card_name(), card);
            let scenario = scenario::get(name).expect("noncombat scenario registered");
            assert_eq!(scenario.settings.start_script, Some(card));
            let inject = scenario::settings_inject_map(scenario.settings.script_settings_inject)
                .unwrap_or_default();
            for commit in [CATALOG_COMMIT_A, CATALOG_COMMIT_B] {
                let path = frozen_catalog_root(commit)
                    .expect("frozen catalog roots checked")
                    .join(path_tail);
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("{name}: read {}: {error}", path.display()));
                let declared = declared_source_settings(&source);
                for id in inject.keys() {
                    assert!(
                        declared.contains(id),
                        "{name}: {card} at {commit} does not declare setting {id:?}"
                    );
                }
            }
        }
    }

    /// `ClimbingBoots` was introduced in the 964 reference catalog and does not
    /// exist in the two historical catalogs the support matrix freezes
    /// (`rs2b0t-100adccc…` and `rs2b0t-8e7d965b…` have no
    /// `src/bot/scripts/ClimbingBoots`). Its inject ids are therefore checked
    /// against the 964 source only — never asserted into 100ad/8e7 — and the
    /// two cells must inject the opposite `useTeleport` branch.
    #[test]
    #[ignore = "live: needs caller-provided frozen rs2b0t checkouts from RS2B0T_CATALOGS_ROOT"]
    fn climbing_boots_injects_match_the_frozen_reference_card_schema() {
        let Some(root) = frozen_catalog_root(REFERENCE_COMMIT_964) else {
            return;
        };
        for (name, use_teleport) in [("climbing_boots", false), ("climbing_boots_teleport", true)] {
            let case = CoreCase::parse(name).expect("noncombat case registered");
            assert_eq!(case.card_name(), "ClimbingBoots");
            let scenario = scenario::get(name).expect("noncombat scenario registered");
            assert_eq!(scenario.settings.start_script, Some("ClimbingBoots"));
            let inject = scenario::settings_inject_map(scenario.settings.script_settings_inject)
                .unwrap_or_default();
            assert_eq!(inject.get("useTeleport"), Some(&json!(use_teleport)));
            assert_eq!(inject.get("runeStock"), Some(&json!(1.0)));
            let path = root.join("src/bot/scripts/ClimbingBoots/ClimbingBoots.ts");
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{name}: read {}: {error}", path.display()));
            let declared = declared_source_settings(&source);
            for id in inject.keys() {
                assert!(
                    declared.contains(id),
                    "{name}: ClimbingBoots at {REFERENCE_COMMIT_964} does not declare setting {id:?}"
                );
            }
        }
    }
}
