//! Ignored LIVE=1 proof of native Quester Cook's authored-bank ranking from
//! Ardougne and Catherby. The fixture seeds the account at Cook stage 1 with
//! an empty inventory, then starts the production path at the tested origin.
//! Real CpuPix3D frames and JSON receipts retain the bank-arrival evidence.
//!
//! Run against the shared local 289 engine with a throwaway HOME, for example:
//! `env HOME="$(mktemp -d)" LIVE=1 BOT_LIVE_NAME_PREFIX=bc BOT_CPU=1 BOT_NAV_BUILD=skip WORLD_NAV_PACK=/absolute/path/to/274bot.navpack WORLD_ENGINE_DIR=/absolute/path/to/engine RS2B0T=/absolute/path/to/rs2b0t BOT_CACHE_DIR=/absolute/path/to/cache LIVE_EVIDENCE_DIR=/absolute/path/to/evidence cargo test --locked -p host-play --features live-harness,test-support --test bank_choice_live -- --ignored --nocapture --test-threads=1`

#![cfg(feature = "live-harness")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::interact;
use api::snapshot::{GameSnapshot, WorldTile};
use host::Pump;
use host_play::evidence_writer::{
    EvidenceJob, EvidenceRequest, EvidenceSidecar, EvidenceWriter, PngColor,
};
use host_play::{ProfileOptions, ScriptStartHandle, SharedClientTemplate};
use scenario::{Proof, RunnerStatus, Scenario, ScenarioRunner, Step, StepKind, Wait};
use script::native::{NativePhase, ScriptStatus, StatusValue};
use serde_json::{json, Map, Value};
use vault::{Profile, ProfileSettings};

const CELL: &str = "bank_choice_cook_local";
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const BANK_ARRIVAL_DEADLINE: Duration = Duration::from_secs(300);
const COOK_ONWARD_DEADLINE: Duration = Duration::from_secs(120);
const BANK_RADIUS: i32 = 2;

#[derive(Debug, Clone, Copy)]
struct Origin {
    name: &'static str,
    start: WorldTile,
    bank: WorldTile,
    bank_name: &'static str,
}

const ORIGINS: &[Origin] = &[
    Origin {
        name: "ardougne",
        start: WorldTile {
            x: 2663,
            z: 3302,
            level: 0,
        },
        bank: WorldTile {
            x: 2655,
            z: 3283,
            level: 0,
        },
        bank_name: "Ardougne East",
    },
    Origin {
        name: "catherby",
        start: WorldTile {
            x: 2840,
            z: 3436,
            level: 0,
        },
        bank: WorldTile {
            x: 2809,
            z: 3441,
            level: 0,
        },
        bank_name: "Catherby",
    },
];

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(label: &str) -> Result<Self, String> {
        let serial = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("clock: {error}"))?
            .as_nanos();
        let path = std::env::temp_dir().join(format!("274bot-bank-choice-{label}-{serial}"));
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
    std::env::var(name).map_err(|_| format!("{name} is required for {CELL} live"))
}

fn required_path(name: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(required(name)?);
    if !path.is_absolute() {
        return Err(format!(
            "{name} must be an absolute path: {}",
            path.display()
        ));
    }
    Ok(path)
}

fn validate_inputs(
    nav_pack: &Path,
    engine_dir: &Path,
    catalog_root: &Path,
    cache_dir: &Path,
    evidence_root: &Path,
    isolated_home: &Path,
) -> Result<(), String> {
    for (name, path, is_file) in [
        ("WORLD_NAV_PACK", nav_pack, true),
        ("WORLD_ENGINE_DIR", engine_dir, false),
        ("RS2B0T", catalog_root, false),
        ("BOT_CACHE_DIR", cache_dir, false),
    ] {
        if is_file && !path.is_file() {
            return Err(format!("{name} is not a file: {}", path.display()));
        }
        if !is_file && !path.is_dir() {
            return Err(format!("{name} is not a directory: {}", path.display()));
        }
    }
    if evidence_root.starts_with(isolated_home) {
        return Err("LIVE_EVIDENCE_DIR must be outside the throwaway HOME".into());
    }
    std::fs::create_dir_all(evidence_root)
        .map_err(|error| format!("create evidence root {}: {error}", evidence_root.display()))
}

fn selected_profile(
    nav_pack: PathBuf,
    engine_dir: PathBuf,
    catalog_root: PathBuf,
    cache_dir: PathBuf,
    temp: &Path,
) -> Result<(Arc<host_play::ServerProfile>, Arc<SharedClientTemplate>), String> {
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(
            std::env::var("WORLD_GAME_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(45594),
        ),
        http_port: Some(
            std::env::var("WORLD_HTTP_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(2080),
        ),
        cache_dir: Some(cache_dir),
        nav_pack: Some(nav_pack),
        engine_dir: Some(engine_dir),
        unpack_dir: Some(temp.join("unpack")),
        vault_path: Some(temp.join("vault")),
        catalog_root: Some(catalog_root),
        ..ProfileOptions::default()
    };
    let profile = options.resolve_preset(None)?.bind_runtime()?;
    if profile.profile_class() != host_play::ProfileClass::Local
        || profile.client().game_host() != "127.0.0.1"
    {
        return Err(format!("{CELL} requires a loopback local profile"));
    }
    let template = SharedClientTemplate::load(Arc::clone(&profile))?;
    if template.world().is_none() {
        return Err("selected template has no navigation world".into());
    }
    Ok((profile, template))
}

fn tile_json(tile: Option<WorldTile>) -> Value {
    tile.map_or(
        Value::Null,
        |tile| json!({"x": tile.x, "z": tile.z, "level": tile.level}),
    )
}

fn observed_tile(snapshot: &GameSnapshot) -> Option<WorldTile> {
    snapshot
        .tile()
        .map(|(x, z, level)| WorldTile { x, z, level })
}

fn tile_distance(tile: WorldTile, target: WorldTile) -> Option<i32> {
    (tile.level == target.level).then(|| (tile.x - target.x).abs().max((tile.z - target.z).abs()))
}

fn text_field<'a>(status: &'a ScriptStatus, key: &str) -> Option<&'a str> {
    status
        .fields
        .iter()
        .find(|field| field.key == key)
        .and_then(|field| match &field.value {
            StatusValue::Text(value) => Some(value.as_ref()),
            _ => None,
        })
}

fn status_json(status: &ScriptStatus) -> Value {
    let fields: Map<String, Value> = status
        .fields
        .iter()
        .map(|field| {
            let value = match &field.value {
                StatusValue::Text(value) => json!(value.as_ref()),
                StatusValue::Integer(value) => json!(value),
                StatusValue::Tile(tile) => {
                    json!({"x": tile.x, "z": tile.z, "level": tile.level})
                }
                StatusValue::Truth(value) => json!(format!("{value:?}")),
                StatusValue::Quest(value) => json!(format!("{value:?}")),
            };
            (field.key.to_owned(), value)
        })
        .collect();
    json!({
        "card": format!("{:?}", status.card),
        "phase": format!("{:?}", status.phase),
        "active_settings": status.active_settings,
        "pending_settings": status.pending_settings,
        "fields": fields,
        "failure": status.failure.as_ref().map(|failure| format!("{failure:?}")),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusKey {
    phase: String,
    quest_id: Option<String>,
    action_state: Option<String>,
    step_id: Option<String>,
    provision: Option<String>,
    sequence: Option<String>,
    step_index: Option<String>,
}

fn status_key(status: &ScriptStatus) -> StatusKey {
    let integer = |key: &str| {
        status
            .fields
            .iter()
            .find(|field| field.key == key)
            .and_then(|field| match &field.value {
                StatusValue::Integer(value) => Some(value.to_string()),
                _ => None,
            })
    };
    StatusKey {
        phase: format!("{:?}", status.phase),
        quest_id: text_field(status, "quest_id").map(str::to_owned),
        action_state: text_field(status, "action_state").map(str::to_owned),
        step_id: text_field(status, "step_id").map(str::to_owned),
        provision: text_field(status, "provision").map(str::to_owned),
        sequence: integer("sequence"),
        step_index: integer("step_index"),
    }
}

struct CaptureRequest {
    label: &'static str,
    receipt: Value,
}

struct BankChoiceState {
    runner: ScenarioRunner,
    account: String,
    origin: Origin,
    start_settings: Map<String, Value>,
    evidence_dir: PathBuf,
    started_at: Instant,
    snapshot: GameSnapshot,
    pump: Pump,
    start_handle: Option<ScriptStartHandle>,
    start_count: u32,
    start_receipt: Option<Value>,
    arrival: Option<Value>,
    arrival_at: Option<Instant>,
    arrival_status_key: Option<StatusKey>,
    arrival_status: Option<Value>,
    after_bank_outcome: Option<Value>,
    pending_capture: Option<CaptureRequest>,
    capture_paths: Vec<(String, String)>,
    capture_error: Option<String>,
    /// Monotonic capture sequence assigned at submit; the FIFO writer
    /// completes in order, so stems match the old synchronous numbering.
    capture_seq: u32,
    /// Captures handed to the background writer, awaiting their outcomes.
    pending_jobs: Vec<PendingChoiceCapture>,
    /// One shared background evidence writer per origin cell.
    evidence: Arc<EvidenceWriter>,
    latest_status: Option<Arc<ScriptStatus>>,
    latest_status_key: Option<StatusKey>,
    native_status_history: Vec<Value>,
    position_trace: Vec<Value>,
    last_trace_tile: Option<WorldTile>,
    last_trace_at: Instant,
    error: Option<String>,
}

impl BankChoiceState {
    fn snapshot_receipt(&self, stage: &str) -> Value {
        let tile = observed_tile(&self.snapshot);
        let local_player = self.snapshot.local_player();
        let bank_open = self.snapshot.bank_component_id() >= 0;
        let inventory = self.snapshot.inventory();
        let mut raw = json!({
            "phase": stage,
            "cell": CELL,
            "origin": self.origin.name,
            "start": tile_json(Some(self.origin.start)),
            "expected_bank": {"name": self.origin.bank_name, "tile": tile_json(Some(self.origin.bank))},
            "observed_tile": tile_json(tile),
            "combat_level": local_player.map(|local| local.player.combat_level),
            "inventory_size": self.snapshot.inventory_size(),
            "inventory_entry_count": inventory.len(),
            "inventory_empty": inventory.is_empty(),
            "bank_open": bank_open,
            "bank_session_generation": self.snapshot.bank_session_generation(),
            "start_count": self.start_count,
            "start_settings": self.start_settings,
            "native_status": self.latest_status.as_deref().map(status_json),
            "elapsed_ms": self.started_at.elapsed().as_millis(),
        });
        if let Some(arrival) = self.arrival.as_ref() {
            raw["bank_arrival"] = arrival.clone();
        }
        if let Some(outcome) = self.after_bank_outcome.as_ref() {
            raw["after_bank_outcome"] = outcome.clone();
        }
        raw
    }

    /// Render (needs the client) and hand the frame to the background
    /// writer; the path lands in `capture_paths` via [`poll_captures`].
    fn save_capture(
        &mut self,
        client: &mut client::client::Client,
        label: &'static str,
        receipt: Value,
    ) {
        self.capture_seq += 1;
        let evidence_dir = self.evidence_dir.clone();
        let evidence = Arc::clone(&self.evidence);
        match submit_live_capture(
            client,
            &evidence_dir,
            label,
            self.capture_seq,
            receipt,
            &evidence,
        ) {
            Ok(pending) => self.pending_jobs.push(pending),
            Err(error) => self.capture_error = Some(error),
        }
    }

    /// Move finished background captures into `capture_paths`. The run loop
    /// already waits for the terminal capture under its deadline; this is
    /// the bounded cell-end flush.
    fn poll_captures(&mut self) {
        let evidence = Arc::clone(&self.evidence);
        let mut completed = Vec::new();
        self.pending_jobs
            .retain(|pending| match evidence.poll(&pending.job) {
                Some(outcome) => {
                    completed.push((
                        pending.label.clone(),
                        pending.png_path.display().to_string(),
                        outcome.into_error(),
                    ));
                    false
                }
                None => true,
            });
        for (label, path, error) in completed {
            match error {
                None => self.capture_paths.push((label, path)),
                Some(error) => {
                    // A failed background capture must fail the cell like a
                    // synchronous save failure, not sit in `capture_error`
                    // while the driver still PASSes on the terminal file.
                    if self.error.is_none() {
                        self.error = Some(format!("{label} evidence capture failed: {error}"));
                    }
                    self.capture_error = Some(error);
                }
            }
        }
    }

    fn queue_capture(&mut self, label: &'static str, stage: &str) {
        if self.pending_capture.is_none()
            && !self
                .capture_paths
                .iter()
                .any(|(captured, _)| captured == label)
            && !self
                .pending_jobs
                .iter()
                .any(|pending| pending.label == label)
        {
            self.pending_capture = Some(CaptureRequest {
                label,
                receipt: self.snapshot_receipt(stage),
            });
        }
    }

    fn record_after_bank(&mut self, kind: &str, status: Option<&ScriptStatus>) {
        if self.after_bank_outcome.is_some() {
            return;
        }
        let detail = status.and_then(|status| {
            text_field(status, "block_reason")
                .or_else(|| text_field(status, "last_failure"))
                .map(str::to_owned)
        });
        let possible_danger_refusal = detail.as_ref().is_some_and(|message| {
            let lower = message.to_ascii_lowercase();
            lower.contains("zone") || lower.contains("danger") || lower.contains("wilderness")
        });
        self.after_bank_outcome = Some(json!({
            "kind": kind,
            "elapsed_ms": self.started_at.elapsed().as_millis(),
            "observed_tile": tile_json(observed_tile(&self.snapshot)),
            "bank_open": self.snapshot.bank_component_id() >= 0,
            "native_status": status.map(status_json),
            "native_failure": status.and_then(|status| status.failure.as_ref().map(|failure| format!("{failure:?}"))),
            "block_detail": detail,
            "possible_danger_zone_refusal": possible_danger_refusal,
        }));
        self.queue_capture("03-after-bank", "after-bank-outcome");
    }

    fn observe_status(&mut self, status: Option<Arc<ScriptStatus>>) {
        let Some(status) = status else {
            return;
        };
        if status.card != script::CompiledId("Quester") {
            self.error = Some(format!(
                "native status belongs to {:?}, not Quester",
                status.card
            ));
            return;
        }
        let key = status_key(&status);
        if self.latest_status_key.as_ref() != Some(&key) {
            self.native_status_history.push(status_json(&status));
            if self.native_status_history.len() > 64 {
                self.native_status_history.remove(0);
            }
            self.latest_status_key = Some(key.clone());
        }
        self.latest_status = Some(status.clone());
        if status.phase == NativePhase::Blocked && self.arrival.is_none() {
            self.error = Some(format!(
                "Cook blocked before the local-bank arrival gate: {:?}",
                status.failure
            ));
            return;
        }
        if self.arrival.is_none() || text_field(&status, "quest_id") != Some("cook") {
            return;
        }
        if self.arrival_status_key.is_none() {
            self.arrival_status_key = Some(key);
            self.arrival_status = Some(status_json(&status));
            if matches!(status.phase, NativePhase::Blocked | NativePhase::Complete) {
                self.record_after_bank(
                    "native terminal phase observed after local bank arrival",
                    Some(&status),
                );
            }
            return;
        }
        if status.phase == NativePhase::Blocked {
            self.record_after_bank(
                "native blocked outcome after local bank arrival",
                Some(&status),
            );
        } else if status.phase == NativePhase::Complete {
            self.record_after_bank("Cook completed after local bank arrival", Some(&status));
        }
    }

    fn start_ready(&self) -> bool {
        observed_tile(&self.snapshot) == Some(self.origin.start)
            && self
                .snapshot
                .local_player()
                .is_some_and(|local| local.player.combat_level == 3)
            && self.snapshot.inventory_size() > 0
            && self.snapshot.inventory().is_empty()
            && self.snapshot.bank_component_id() < 0
    }

    fn frame(&mut self, client: &mut client::client::Client, hold: bool) {
        let drain = self.pump.drain_client(client);
        host::publish_snapshot(&mut self.snapshot, client, drain);
        if let Some(tile) = observed_tile(&self.snapshot) {
            let now = Instant::now();
            if self.last_trace_tile != Some(tile)
                || now.duration_since(self.last_trace_at) >= Duration::from_secs(1)
            {
                self.position_trace.push(json!({
                    "elapsed_ms": self.started_at.elapsed().as_millis(),
                    "tile": tile_json(Some(tile)),
                    "bank_open": self.snapshot.bank_component_id() >= 0,
                    "native_status": self.latest_status.as_deref().map(status_json),
                }));
                self.last_trace_tile = Some(tile);
                self.last_trace_at = now;
            }
        }
        if !client.ingame || client.scene_state != 2 {
            return;
        }

        if self.runner.on_start_script() && self.start_count == 0 {
            if !self.start_ready() {
                self.runner.tick_with_hold(client, true);
                return;
            }
            let receipt = self.snapshot_receipt("start");
            self.save_capture(client, "01-start", receipt.clone());
            if let Some(error) = self.capture_error.as_ref() {
                self.error = Some(format!("start evidence capture failed: {error}"));
                return;
            }
            self.start_receipt = Some(receipt);
            let Some(handle) = self.start_handle.as_ref() else {
                self.error = Some("Quester Start reached before ScriptStartHandle install".into());
                return;
            };
            match handle.start_compiled(
                &self.account,
                script::CompiledId("Quester"),
                self.start_settings.clone(),
            ) {
                Ok(()) => self.start_count = 1,
                Err(error) => {
                    self.error = Some(format!("Quester compiled Start failed: {error}"));
                    return;
                }
            }
        }

        let tile = observed_tile(&self.snapshot);
        let bank_open = self.snapshot.bank_component_id() >= 0;
        let cook_active = self
            .latest_status
            .as_ref()
            .is_some_and(|status| text_field(status, "quest_id") == Some("cook"));
        if self.start_count == 1
            && self.arrival.is_none()
            && cook_active
            && bank_open
            && tile.is_some_and(|tile| {
                tile_distance(tile, self.origin.bank)
                    .is_some_and(|distance| distance <= BANK_RADIUS)
            })
        {
            let tile = tile.expect("checked above");
            self.arrival_at = Some(Instant::now());
            self.arrival = Some(json!({
                "elapsed_ms": self.started_at.elapsed().as_millis(),
                "expected_bank": self.origin.bank_name,
                "expected_bank_tile": tile_json(Some(self.origin.bank)),
                "observed_tile": tile_json(Some(tile)),
                "distance": tile_distance(tile, self.origin.bank),
                "bank_open": true,
                "bank_session_generation": self.snapshot.bank_session_generation(),
                "native_status": self.latest_status.as_deref().map(status_json),
                "gate": "live Quester Cook status + observed player at expected local bank + open bank session",
            }));
            self.queue_capture("02-bank-arrival", "bank-arrival");
        }

        if self.arrival.is_some() && self.after_bank_outcome.is_none() {
            let status = self.latest_status.clone();
            let left_bank = tile.is_some_and(|tile| {
                tile_distance(tile, self.origin.bank).is_none_or(|distance| distance > BANK_RADIUS)
            });
            if left_bank {
                self.record_after_bank(
                    "player physically left the selected local bank",
                    status.as_deref(),
                );
            } else if let Some(status) = status.as_deref() {
                if status.phase == NativePhase::Blocked {
                    self.record_after_bank(
                        "native blocked outcome after local bank arrival",
                        Some(status),
                    );
                } else if status.phase == NativePhase::Complete {
                    self.record_after_bank("Cook completed after local bank arrival", Some(status));
                }
            }
        }

        if let Some(request) = self.pending_capture.take() {
            self.save_capture(client, request.label, request.receipt);
            if let Some(error) = self.capture_error.as_ref() {
                self.error = Some(format!(
                    "{} evidence capture failed: {error}",
                    request.label
                ));
                return;
            }
        }
        self.poll_captures();
        if !matches!(
            self.runner.status(),
            RunnerStatus::Passed | RunnerStatus::Failed(_)
        ) {
            self.runner.tick_with_hold(client, hold);
        }
    }

    fn receipt(&self, run_state: script::RunState, lifecycle: Option<String>) -> Value {
        json!({
            "cell": CELL,
            "origin": self.origin.name,
            "account": self.account,
            "card": "Quester",
            "authored_quest": "cook",
            "start_settings": self.start_settings,
            "start": self.start_receipt,
            "bank_arrival": self.arrival,
            "arrival_native_status": self.arrival_status,
            "after_bank_outcome": self.after_bank_outcome,
            "native_status_history": self.native_status_history,
            "position_trace": self.position_trace,
            "start_count": self.start_count,
            "run_state": format!("{run_state:?}"),
            "lifecycle": lifecycle,
            "scenario_status": format!("{:?}", self.runner.status()),
            "captures": self.capture_paths.iter().map(|(step, path)| json!({"step": step, "path": path})).collect::<Vec<_>>(),
            "capture_error": self.capture_error,
            "observed_quest_completion_required": false,
        })
    }
}

fn make_cook_scenario(
    origin: Origin,
    fixture: &str,
) -> Result<(Scenario, Map<String, Value>), String> {
    let mut scenario =
        scenario::get(fixture).ok_or_else(|| format!("scenario registry has no {fixture}"))?;
    if scenario.name != fixture || scenario.settings.start_script != Some("Quester") {
        return Err(format!(
            "{fixture} must start Quester, got name={} start={:?}",
            scenario.name, scenario.settings.start_script
        ));
    }
    let settings = scenario::settings_inject_map(scenario.settings.script_settings_inject)
        .ok_or("Cook fixture has no compiled Start settings")?;
    if settings.len() != 1 || settings.get("quests") != Some(&json!(["cook"])) {
        return Err(format!(
            "Cook fixture must select only the authored Cook Path, got {settings:?}"
        ));
    }

    let reset_index = scenario
        .steps
        .iter()
        .position(|step| step.name == "reset quest stage")
        .ok_or("quester_cook scenario has no reset quest stage")?;
    // Ingredients become active only at cook:1. At cook:0 the authored path
    // correctly talks to the Cook before it has any reason to visit a bank.
    scenario.steps[reset_index] = Step {
        name: "reset quest stage",
        kind: StepKind::Perform {
            send: Box::new(|client, _| {
                interact::cheat(client, "setvar cookquest 1");
                interact::cheat(client, "getvar cookquest").is_sent()
            }),
        },
        wait: Wait {
            arm: Proof::Chat {
                needle: "get cookquest: 1",
            },
            budget_ticks: 200,
        },
    };
    scenario.steps.insert(
        reset_index,
        Step {
            name: "reset minted account to combat 3",
            kind: StepKind::Perform {
                send: Box::new(|client, _| interact::cheat(client, "minme").is_sent()),
            },
            wait: Wait {
                arm: Proof::Stat { id: 3, min: 10 },
                budget_ticks: 80,
            },
        },
    );
    let stand_index = scenario
        .steps
        .iter()
        .position(|step| step.name == "stand at the quest start")
        .ok_or("quester_cook scenario has no authored start stand")?;
    let mut stand = scenario.steps.remove(stand_index);
    stand.kind = StepKind::Perform {
        send: Box::new(move |client, _| {
            interact::cheat(
                client,
                &interact::tele_args(origin.start.level, origin.start.x, origin.start.z),
            )
            .is_sent()
        }),
    };
    stand.wait.arm = Proof::Arrived {
        x: origin.start.x,
        z: origin.start.z,
        level: origin.start.level,
    };
    // Relog triggers the host's mainland hop. Establish the tested origin
    // only after that relog, so Start cannot be followed by a Lumbridge reset.
    let start_index = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, StepKind::StartScript))
        .ok_or("quester_cook scenario has no compiled Start step")?;
    scenario.steps.insert(start_index, stand);
    scenario.settings.nav.engine_speed_ms = None;
    Ok((scenario, settings))
}

fn mint_profile(account: &str, password: &str, offset: i32) -> Result<Profile, String> {
    let uid = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("clock: {error}"))?
        .as_millis()
        .checked_rem(i32::MAX as u128)
        .ok_or("uid clock overflow")? as i32;
    Ok(Profile {
        username: account.to_owned(),
        password: password.to_owned().into(),
        uid: uid.saturating_add(offset),
        settings: ProfileSettings::default(),
    })
}

/// A capture handed to the background writer, awaiting its outcome. The PNG
/// path is fixed at submit; completions are recorded by the hook poll.
struct PendingChoiceCapture {
    label: String,
    png_path: PathBuf,
    job: EvidenceJob,
}

/// The slot-thread half of a bank-choice capture: guard, render (needs the
/// client) and hand the pixels plus the JSON receipt to the shared
/// background evidence writer for encode and write.
fn submit_live_capture(
    client: &mut client::client::Client,
    directory: &Path,
    label: &str,
    sequence: u32,
    receipt: Value,
    writer: &EvidenceWriter,
) -> Result<PendingChoiceCapture, String> {
    if !client.ingame || client.scene_state != 2 {
        return Err(format!(
            "capture {label} requires ingame && scene_state == 2, got ingame={} scene_state={}",
            client.ingame, client.scene_state
        ));
    }
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_millis();
    let stem = format!("{epoch_ms}Z_{sequence:02}-{label}");
    let render_start = Instant::now();
    let mut renderer = client::render::Renderer::new_prefer(client.config.lowmem, false);
    let was_draw = client.draw;
    client.set_draw(true);
    let frame = renderer.mainredraw(client);
    client.set_draw(was_draw);
    let client::render::backend::FrameOutput::PixMap(pixels) = frame else {
        return Err("live capture did not return a CPU PixMap; run with BOT_CPU=1".into());
    };
    println!(
        "capture-render site=bank_choice {stem} {}x{} render_ms={:.1}",
        pixels.width,
        pixels.height,
        render_start.elapsed().as_secs_f64() * 1000.0,
    );
    let mut receipt = receipt;
    receipt["frame"] = json!({
        "ingame": client.ingame,
        "scene_state": client.scene_state,
        "renderer": "real Client CpuPix3D framebuffer",
        "width": pixels.width,
        "height": pixels.height,
    });
    let png_path = directory.join(format!("{stem}.png"));
    let job = writer.submit(EvidenceRequest {
        png_path: png_path.clone(),
        width: pixels.width as u32,
        height: pixels.height as u32,
        pixels: pixels.pixels,
        color: PngColor::Rgba,
        sidecar: Some(EvidenceSidecar {
            path: directory.join(format!("{stem}.json")),
            receipt,
            patch_error: None,
        }),
    });
    Ok(PendingChoiceCapture {
        label: label.to_owned(),
        png_path,
        job,
    })
}

fn bank_choice_terminal_gate(
    arrival_observed: bool,
    after_bank_kind: Option<&str>,
    capture_finished: bool,
    lifecycle: Option<script::ScriptTerminalState>,
    deadline_reached: bool,
) -> Result<bool, &'static str> {
    let failed = lifecycle == Some(script::ScriptTerminalState::Failed);
    if matches!(
        lifecycle,
        Some(script::ScriptTerminalState::Cancelled | script::ScriptTerminalState::Stopped)
    ) || (failed && !arrival_observed)
    {
        return Err("Cook lifecycle ended unexpectedly");
    }
    if let Some(kind) = after_bank_kind {
        if !matches!(
            kind,
            "native blocked outcome after local bank arrival"
                | "native terminal phase observed after local bank arrival"
                | "Cook completed after local bank arrival"
                | "player physically left the selected local bank"
        ) {
            return Err("Cook recorded an unaccepted after-bank outcome");
        }
    }
    if arrival_observed && after_bank_kind.is_some() && capture_finished {
        return Ok(true);
    }
    // A permitted Blocked result publishes Failed before its CPU capture
    // finishes. Retain the existing deadline while that evidence is pending.
    if deadline_reached && failed {
        return Err("Cook failed without a finished accepted after-bank capture");
    }
    Ok(false)
}

fn run_origin(
    profile: &Arc<host_play::ServerProfile>,
    template: &Arc<SharedClientTemplate>,
    origin: Origin,
    account: String,
    password: String,
    evidence_root: &Path,
) -> Result<(), String> {
    let (scenario, start_settings) = make_cook_scenario(origin, "quester_cook")?;
    let scenario_deadline = scenario.settings.deadline;
    let output_serial = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    let evidence_dir = evidence_root.join(format!(
        "{CELL}_{}_{}_{}Z",
        origin.name, account, output_serial
    ));
    std::fs::create_dir_all(&evidence_dir)
        .map_err(|error| format!("create {}: {error}", evidence_dir.display()))?;

    let mut runner = ScenarioRunner::with_world(scenario, template.world());
    runner.set_map_members(profile.map_members());
    runner.set_live_names(std::slice::from_ref(&account));
    runner.set_shot_sink(Box::new(|_, _| {}));
    let evidence = Arc::new(EvidenceWriter::new(
        host_play::evidence_writer::DEFAULT_QUEUE_BOUND,
    ));
    let state = Arc::new(Mutex::new(BankChoiceState {
        runner,
        account: account.clone(),
        origin,
        start_settings: start_settings.clone(),
        evidence_dir: evidence_dir.clone(),
        started_at: Instant::now(),
        snapshot: GameSnapshot::new(),
        pump: Pump::new(),
        start_handle: None,
        start_count: 0,
        start_receipt: None,
        arrival: None,
        arrival_at: None,
        arrival_status_key: None,
        arrival_status: None,
        after_bank_outcome: None,
        pending_capture: None,
        capture_paths: Vec::new(),
        capture_error: None,
        capture_seq: 0,
        pending_jobs: Vec::new(),
        evidence,
        latest_status: None,
        latest_status_key: None,
        native_status_history: Vec::new(),
        position_trace: Vec::new(),
        last_trace_tile: None,
        last_trace_at: Instant::now(),
        error: None,
    }));
    let frame_state = Arc::clone(&state);
    let frame_account = account.clone();
    let mut play = host_play::run_with_template(
        Arc::clone(template),
        true,
        vec![],
        |_| (None, None),
        move |client, username, hold| {
            if username == frame_account {
                if let Ok(mut slot) = frame_state.lock() {
                    slot.frame(client, hold.hold);
                }
            }
        },
    )?;
    {
        let mut slot = state.lock().map_err(|_| "bank-choice state poisoned")?;
        slot.runner.set_obj_names(play.obj_names());
        slot.start_handle = Some(play.script_start_handle());
    }
    play.try_spawn_slot(mint_profile(&account, &password, 1)?, None, None, None)?;
    play.focus(&account);
    println!(
        "{}",
        json!({
            "phase": "identity",
            "cell": CELL,
            "profile": profile.label(),
            "game_port": profile.client().game_port(),
            "nav_pack": profile.nav_pack(),
            "engine_dir": std::env::var("WORLD_ENGINE_DIR").ok(),
            "catalog_root": std::env::var("RS2B0T").ok(),
            "cache_dir": std::env::var("BOT_CACHE_DIR").ok(),
            "account": account,
            "origin": origin.name,
            "start_tile": tile_json(Some(origin.start)),
            "expected_bank": {"name": origin.bank_name, "tile": tile_json(Some(origin.bank))},
            "card": "Quester",
            "start_settings": start_settings,
            "scenario": "quester_cook",
            "evidence_dir": evidence_dir,
            "scenario_deadline_seconds": scenario_deadline.as_secs(),
        })
    );

    let test_started = Instant::now();
    let result = loop {
        let status = play.script_native_status(&account);
        let run_state = play.script_state(&account);
        let lifecycle = play.script_lifecycle_receipt(&account);
        let script_error = play.script_last_error(&account);
        let (arrival_at, terminal_gate, state_error, capture_error, scenario_status) = {
            let mut slot = state.lock().map_err(|_| "bank-choice state poisoned")?;
            if slot.runner.take_relog_login() {
                if let Some(arm) = play.arm(&account) {
                    arm.arm_explicit_login();
                }
            }
            if run_state == script::RunState::Running {
                slot.runner.observe_script_running();
            }
            slot.observe_status(status.clone());
            // Poll completions on the driver too so a failed capture fails
            // fast even between slot frames; `poll_captures` promotes the
            // worker error to `slot.error` like the other sites.
            slot.poll_captures();
            (
                slot.arrival_at,
                bank_choice_terminal_gate(
                    slot.arrival_at.is_some(),
                    slot.after_bank_outcome
                        .as_ref()
                        .and_then(|outcome| outcome.get("kind"))
                        .and_then(Value::as_str),
                    slot.pending_jobs.is_empty()
                        && slot
                            .capture_paths
                            .iter()
                            .any(|(step, _)| step == "03-after-bank"),
                    lifecycle.as_ref().map(|receipt| receipt.state),
                    Instant::now()
                        >= slot
                            .arrival_at
                            .map(|arrival| arrival + COOK_ONWARD_DEADLINE)
                            .unwrap_or(test_started + BANK_ARRIVAL_DEADLINE),
                ),
                slot.error.clone(),
                slot.capture_error.clone(),
                slot.runner.status(),
            )
        };
        if let Some(error) = state_error {
            break Err(error);
        }
        // A failed capture must fail the cell even when the terminal file
        // still lands; never PASS with `capture_error` set.
        if let Some(error) = capture_error {
            break Err(format!("bank-choice evidence capture failed: {error}"));
        }
        if let Some(error) = script_error {
            break Err(format!("Quester lifecycle error: {error}"));
        }
        if let Some(status) = status.as_ref() {
            if status.phase == NativePhase::Blocked && arrival_at.is_none() {
                break Err(format!(
                    "Cook blocked before observed local-bank arrival: {:?}",
                    status.failure
                ));
            }
        }
        if let RunnerStatus::Failed(error) = scenario_status {
            break Err(format!("Cook scenario setup failed: {error}"));
        }
        // The gate accepts only the existing outcomes after their capture
        // lands and the evidence queue drains.
        match terminal_gate {
            Ok(true) => break Ok(()),
            Ok(false) => {}
            Err(error) => break Err(format!("{error}: {lifecycle:?}")),
        }
        let deadline = arrival_at
            .map(|arrival| arrival + COOK_ONWARD_DEADLINE)
            .unwrap_or(test_started + BANK_ARRIVAL_DEADLINE);
        if Instant::now() >= deadline {
            let witness = state
                .lock()
                .map_err(|_| "bank-choice state poisoned")?
                .receipt(
                    run_state,
                    lifecycle.as_ref().map(|receipt| format!("{receipt:?}")),
                );
            break Err(format!(
                "{} timed out waiting for observed bank arrival and Cook onward activity (receipt: {witness})",
                origin.name
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    let final_receipt = {
        let slot = state.lock().map_err(|_| "bank-choice state poisoned")?;
        let mut receipt = slot.receipt(
            play.script_state(&account),
            play.script_lifecycle_receipt(&account)
                .as_ref()
                .map(|receipt| format!("{receipt:?}")),
        );
        receipt["result"] = json!(format!("{result:?}"));
        receipt["evidence_dir"] = json!(evidence_dir);
        receipt
    };
    std::fs::write(
        evidence_dir.join("receipt.json"),
        serde_json::to_vec_pretty(&final_receipt).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("write final receipt in {}: {error}", evidence_dir.display()))?;
    println!("{}", final_receipt);
    play.stop_slot(&account);
    result
}

fn run_bank_choice_live() -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") {
        return Ok(());
    }
    required("BOT_LIVE_NAME_PREFIX")?;
    if std::env::var("BOT_CPU").as_deref() != Ok("1") {
        return Err(format!("{CELL} requires BOT_CPU=1 for scene2 PNG evidence"));
    }
    if std::env::var("BOT_NAV_BUILD").as_deref() != Ok("skip") {
        return Err(format!(
            "{CELL} requires BOT_NAV_BUILD=skip and an explicit WORLD_NAV_PACK"
        ));
    }

    let isolated = script::IsolatedEnv::enter(CELL);
    let nav_pack = required_path("WORLD_NAV_PACK")?;
    let engine_dir = required_path("WORLD_ENGINE_DIR")?;
    let catalog_root = required_path("RS2B0T")?;
    let cache_dir = required_path("BOT_CACHE_DIR")?;
    let evidence_root = required_path("LIVE_EVIDENCE_DIR")?;
    validate_inputs(
        &nav_pack,
        &engine_dir,
        &catalog_root,
        &cache_dir,
        &evidence_root,
        &isolated.home,
    )?;
    isolated.set_rs2b0t(&catalog_root);
    api::hostlog::set_debug(true);

    let temp = TempRoot::new(CELL)?;
    let (profile, template) =
        selected_profile(nav_pack, engine_dir, catalog_root, cache_dir, temp.path())?;
    let names = host_play::mint_live_names(ORIGINS.len());
    if names.len() != ORIGINS.len() {
        return Err(format!("failed to mint {} bc live accounts", ORIGINS.len()));
    }
    let entries = host_play::mint_live_entries(&names);
    if entries.len() != ORIGINS.len() {
        return Err(format!(
            "failed to mint credentials for {} bc accounts",
            ORIGINS.len()
        ));
    }

    let mut failures = Vec::new();
    for (index, origin) in ORIGINS.iter().copied().enumerate() {
        let password = entries[index].1.clone();
        if let Err(error) = run_origin(
            &profile,
            &template,
            origin,
            names[index].clone(),
            password,
            &evidence_root,
        ) {
            failures.push(format!("{}: {error}", origin.name));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

#[test]
fn cook_fixture_establishes_origin_after_last_relog_before_start() {
    for &origin in ORIGINS {
        for fixture in ["quester_cook", "quester_cook_resume"] {
            let (scenario, _) = make_cook_scenario(origin, fixture).unwrap();
            let last_relog = scenario
                .steps
                .iter()
                .rposition(|step| matches!(step.kind, StepKind::Relog))
                .unwrap();
            let stand = scenario
                .steps
                .iter()
                .position(|step| step.name == "stand at the quest start")
                .unwrap();
            let start = scenario
                .steps
                .iter()
                .position(|step| matches!(step.kind, StepKind::StartScript))
                .unwrap();
            assert!(last_relog < stand);
            assert_eq!(stand + 1, start);
            let seed = scenario
                .steps
                .iter()
                .position(|step| step.name == "reset quest stage")
                .unwrap();
            assert!(seed < last_relog);
            assert!(matches!(
                scenario.steps[seed].wait.arm,
                Proof::Chat {
                    needle: "get cookquest: 1"
                }
            ));
        }
    }
}

#[test]
fn bank_choice_oracle_waits_for_failed_then_blocked_capture() {
    let failed = Some(script::ScriptTerminalState::Failed);
    assert_eq!(
        bank_choice_terminal_gate(true, None, false, failed, false),
        Ok(false),
    );
    let blocked = Some("native blocked outcome after local bank arrival");
    assert_eq!(
        bank_choice_terminal_gate(true, blocked, false, failed, false),
        Ok(false),
    );
    assert_eq!(
        bank_choice_terminal_gate(true, blocked, true, failed, false),
        Ok(true),
    );
}

#[test]
fn bank_choice_oracle_rejects_failure_before_arrival() {
    assert!(bank_choice_terminal_gate(
        false,
        None,
        false,
        Some(script::ScriptTerminalState::Failed),
        false,
    )
    .is_err());
}

#[test]
fn bank_choice_oracle_rejects_failed_without_capture_at_deadline() {
    for outcome in [
        None,
        Some("native blocked outcome after local bank arrival"),
    ] {
        assert!(bank_choice_terminal_gate(
            true,
            outcome,
            false,
            Some(script::ScriptTerminalState::Failed),
            true,
        )
        .is_err());
    }
}

#[test]
fn bank_choice_oracle_rejects_unaccepted_after_bank_outcome() {
    assert!(bank_choice_terminal_gate(
        true,
        Some("route merely queued"),
        true,
        Some(script::ScriptTerminalState::Failed),
        false,
    )
    .is_err());
}

#[test]
#[ignore = "requires LIVE=1, an owned BOT_LIVE_NAME_PREFIX, BOT_CPU=1, BOT_NAV_BUILD=skip, explicit WORLD_NAV_PACK/WORLD_ENGINE_DIR/RS2B0T/BOT_CACHE_DIR/LIVE_EVIDENCE_DIR and local 289 engine"]
fn quester_cook_local_bank_choice() {
    run_bank_choice_live().unwrap();
}

/// Same authored Cook fixture and real CPU capture path, with one per-account
/// death after quest progress. No teleport or item/XP injection occurs after Start.
#[derive(Default)]
struct RecoveryWitness {
    latest_status: Option<Arc<ScriptStatus>>,
    latest_tile: Option<WorldTile>,
    latest_hitpoints: Option<i32>,
    death_sent: bool,
    death_observed: bool,
    respawn_observed: bool,
    captures: Vec<PathBuf>,
    error: Option<String>,
    capture_seq: u32,
    pending_jobs: Vec<PendingChoiceCapture>,
}

fn run_quester_recovery_live() -> Result<(), String> {
    if std::env::var("LIVE").as_deref() != Ok("1") {
        return Ok(());
    }
    if std::env::var("BOT_LIVE_NAME_PREFIX").as_deref() != Ok("r2")
        || std::env::var("BOT_CPU").as_deref() != Ok("1")
        || std::env::var("BOT_NAV_BUILD").as_deref() != Ok("skip")
    {
        return Err("Quester recovery requires prefix r2, BOT_CPU=1 and BOT_NAV_BUILD=skip".into());
    }
    let isolated = script::IsolatedEnv::enter("quester-recovery-r2");
    let nav_pack = required_path("WORLD_NAV_PACK")?;
    let engine_dir = required_path("WORLD_ENGINE_DIR")?;
    let catalog_root = required_path("RS2B0T")?;
    let cache_dir = required_path("BOT_CACHE_DIR")?;
    let evidence_root = required_path("LIVE_EVIDENCE_DIR")?;
    validate_inputs(
        &nav_pack,
        &engine_dir,
        &catalog_root,
        &cache_dir,
        &evidence_root,
        &isolated.home,
    )?;
    isolated.set_rs2b0t(&catalog_root);
    let temp = TempRoot::new("quester-recovery-r2")?;
    let (profile, template) =
        selected_profile(nav_pack, engine_dir, catalog_root, cache_dir, temp.path())?;
    let names = host_play::mint_live_names(1);
    let account = names.first().ok_or("no recovery account")?.clone();
    let entries = host_play::mint_live_entries(&names);
    let password = entries.first().ok_or("no recovery credential")?.1.clone();
    let directory = evidence_root.join(format!(
        "quester_recovery_{}_{}Z",
        account,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_secs()
    ));
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let (scenario, start_settings) = make_cook_scenario(
        Origin {
            name: "recovery",
            start: WorldTile {
                x: 3209,
                z: 3215,
                level: 0,
            },
            bank: WorldTile {
                x: 3208,
                z: 3220,
                level: 2,
            },
            bank_name: "Lumbridge Castle",
        },
        "quester_cook_resume",
    )?;
    let deadline = Instant::now() + scenario.settings.deadline + Duration::from_secs(15);
    let mut runner = ScenarioRunner::with_world(scenario, template.world());
    runner.set_map_members(profile.map_members());
    runner.set_live_names(&names);
    runner.set_shot_sink(Box::new(|_, _| {}));
    let runner = Arc::new(Mutex::new(runner));
    let witness = Arc::new(Mutex::new(RecoveryWitness::default()));
    let evidence = Arc::new(EvidenceWriter::new(
        host_play::evidence_writer::DEFAULT_QUEUE_BOUND,
    ));
    let start_handle = Arc::new(Mutex::new(None::<ScriptStartHandle>));
    let start_count = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let frame_runner = Arc::clone(&runner);
    let frame_witness = Arc::clone(&witness);
    let frame_evidence = Arc::clone(&evidence);
    let frame_handle = Arc::clone(&start_handle);
    let frame_count = Arc::clone(&start_count);
    let frame_account = account.clone();
    let frame_directory = directory.clone();
    let frame_snapshot = Mutex::new((GameSnapshot::new(), Pump::new()));
    let mut play = host_play::run_with_template(
        Arc::clone(&template),
        true,
        vec![],
        |_| (None, None),
        move |client, username, hold| {
            if username != frame_account {
                return;
            }
            let mut frame_snapshot = frame_snapshot
                .lock()
                .expect("frame_snapshot mutex poisoned");
            let (snapshot, pump) = &mut *frame_snapshot;
            host::publish_snapshot(snapshot, client, pump.drain_client(client));
            let mut runner = frame_runner.lock().expect("frame_runner mutex poisoned");
            let mut witness = frame_witness.lock().expect("frame_witness mutex poisoned");
            witness.latest_tile = observed_tile(snapshot);
            witness.latest_hitpoints = snapshot
                .stats()
                .iter()
                .find(|stat| stat.name == "hitpoints")
                .map(|stat| stat.effective);
            if runner.on_start_script()
                && frame_count.load(std::sync::atomic::Ordering::Relaxed) == 0
            {
                let result = frame_handle
                    .lock()
                    .expect("frame_handle mutex poisoned")
                    .as_ref()
                    .ok_or_else(|| "recovery Start handle not installed".to_owned())
                    .and_then(|handle| {
                        handle.start_compiled(
                            &frame_account,
                            script::CompiledId("Quester"),
                            start_settings.clone(),
                        )
                    });
                match result {
                    Ok(()) => {
                        frame_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    Err(error) => witness.error = Some(error),
                }
            }
            if !matches!(
                runner.status(),
                RunnerStatus::Passed | RunnerStatus::Failed(_)
            ) {
                runner.tick_with_hold(client, hold.hold);
            }
            if !client.ingame || client.scene_state != 2 {
                return;
            }
            let progress = witness.latest_status.as_ref().is_some_and(|status| {
                text_field(status, "quest_id") == Some("cook")
                    && text_field(status, "colour") == Some("in_progress")
            }) && snapshot
                .inventory()
                .iter()
                .any(|item| item.def.id == 1944 && item.count > 0);
            let label = if progress && !witness.death_sent && !hold.hold {
                if interact::cheat(client, "~death").is_sent() {
                    witness.death_sent = true;
                    Some("01-death-after-quest-progress")
                } else {
                    None
                }
            } else if witness.death_sent
                && !witness.death_observed
                && snapshot
                    .chat_lines()
                    .iter()
                    .any(|line| script::native::death::is_death_line(&line.text))
            {
                witness.death_observed = true;
                Some("02-death-chat")
            } else if witness.death_observed
                && !witness.respawn_observed
                && observed_tile(snapshot)
                    .is_some_and(|tile| script::native::death::RESPAWN_SQUARE.contains(tile))
                && snapshot
                    .stats()
                    .iter()
                    .any(|stat| stat.name == "hitpoints" && stat.effective > 0)
            {
                witness.respawn_observed = true;
                Some("03-respawn")
            } else if witness.respawn_observed
                && witness.captures.len() == 3
                && matches!(runner.status(), RunnerStatus::Passed)
            {
                Some("04-completed-after-recovery")
            } else {
                None
            };
            if let Some(label) = label {
                let receipt = json!({
                    "request": "RECOVERY-R2-1",
                    "account": frame_account,
                    "step": label,
                    "tile": tile_json(observed_tile(snapshot)),
                    "native_status": witness.latest_status.as_ref().map(|status| status_json(status)),
                    "death_sent": witness.death_sent,
                    "death_observed": witness.death_observed,
                    "respawn_observed": witness.respawn_observed,
                    "quest_statuses": format!("{:?}", snapshot.quest_statuses()),
                    "inventory": format!("{:?}", snapshot.inventory()),
                    "stats": format!("{:?}", snapshot.stats()),
                    "chat": format!("{:?}", snapshot.chat_lines()),
                    "scenario_status": format!("{:?}", runner.status()),
                });
                witness.capture_seq += 1;
                let sequence = witness.capture_seq;
                match submit_live_capture(
                    client,
                    &frame_directory,
                    label,
                    sequence,
                    receipt,
                    &frame_evidence,
                ) {
                    Ok(pending) => witness.pending_jobs.push(pending),
                    Err(error) => witness.error = Some(error),
                }
            }
            // Completions land here; the driver loop already waits for all
            // four captures under its deadline, which is the bounded flush.
            let mut completed = Vec::new();
            witness
                .pending_jobs
                .retain(|pending| match frame_evidence.poll(&pending.job) {
                    Some(outcome) => {
                        completed.push((pending.png_path.clone(), outcome.into_error()));
                        false
                    }
                    None => true,
                });
            for (png_path, error) in completed {
                match error {
                    None => witness.captures.push(png_path),
                    Some(error) => witness.error = Some(error),
                }
            }
        },
    )?;
    runner
        .lock()
        .expect("runner mutex poisoned")
        .set_obj_names(play.obj_names());
    *start_handle.lock().expect("start_handle mutex poisoned") = Some(play.script_start_handle());
    play.try_spawn_slot(mint_profile(&account, &password, 1)?, None, None, None)?;
    play.focus(&account);
    let result = loop {
        let status = play.script_native_status(&account);
        let run_state = play.script_state(&account);
        let mut runner = runner.lock().expect("runner mutex poisoned");
        if runner.take_relog_login() {
            if let Some(arm) = play.arm(&account) {
                arm.arm_explicit_login();
            }
        }
        let mut witness = witness.lock().expect("witness mutex poisoned");
        if status.is_some() {
            witness.latest_status.clone_from(&status);
        }
        if let Some(error) = witness.error.as_ref() {
            break Err(error.clone());
        }
        if let Some(error) = play.script_last_error(&account) {
            break Err(error);
        }
        if status
            .as_ref()
            .is_some_and(|status| status.phase == NativePhase::Blocked)
        {
            break Err(format!("Quester blocked during recovery: {status:?}"));
        }
        if run_state == script::RunState::Running {
            runner.observe_script_running();
        }
        match runner.status() {
            RunnerStatus::Failed(error) => break Err(error),
            RunnerStatus::Passed if witness.captures.len() == 4 => {
                let deaths = witness.latest_status.as_ref().and_then(|status| {
                    status
                        .fields
                        .iter()
                        .find_map(|field| (field.key == "deaths").then_some(&field.value))
                });
                let completed = play
                    .script_lifecycle_receipt(&account)
                    .is_some_and(|receipt| receipt.state == script::ScriptTerminalState::Completed);
                if witness.death_sent
                    && witness.death_observed
                    && witness.respawn_observed
                    && deaths == Some(&StatusValue::Integer(1))
                    && start_count.load(std::sync::atomic::Ordering::Relaxed) == 1
                    && run_state == script::RunState::Idle
                    && completed
                {
                    break Ok(());
                }
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            break Err(format!(
                "Quester recovery timed out: {:?}, status={status:?}",
                runner.status()
            ));
        }
        drop(runner);
        drop(witness);
        std::thread::sleep(POLL_INTERVAL);
    };
    let witness = witness.lock().expect("witness mutex poisoned");
    let receipt = json!({
        "request": "RECOVERY-R2-1",
        "result": format!("{result:?}"),
        "account": account,
        "game_port": profile.client().game_port(),
        "nav_pack": profile.nav_pack(),
        "start_count": start_count.load(std::sync::atomic::Ordering::Relaxed),
        "death_sent": witness.death_sent,
        "death_observed": witness.death_observed,
        "respawn_observed": witness.respawn_observed,
        "last_tile": tile_json(witness.latest_tile),
        "last_hitpoints": witness.latest_hitpoints,
        "captures": witness.captures,
        "native_status": witness.latest_status.as_ref().map(|status| status_json(status)),
        "lifecycle": format!("{:?}", play.script_lifecycle_receipt(&account)),
    });
    drop(witness);
    std::fs::write(
        directory.join("receipt.json"),
        serde_json::to_vec_pretty(&receipt).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    println!("{receipt}");
    play.stop_slot(&account);
    result
}

#[test]
#[ignore = "requires LIVE=1, prefix r2, BOT_CPU=1, explicit nav/engine/catalog/cache/evidence paths and shared 289 engine"]
fn quester_death_recovery_r2() {
    run_quester_recovery_live().unwrap();
}
