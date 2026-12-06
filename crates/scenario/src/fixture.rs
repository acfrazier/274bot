//! Explicit PREPARE vs RUN-PREPARED fixture split for production harnesses.
//!
//! Dev `--live` scenarios seed with cheats (mainland hop, tele, stats, items).
//! Under `NODE_PRODUCTION` those cheats are rejected (staff 0), so the same
//! scenario hangs forever. Split the path:
//!
//! - **Prepare** (offline): write a real server-native `.sav` via the engine's
//!   own `Player.save()` + `PlayerLoading` roundtrip helper under
//!   `tools/harness/`. No live engine, no setup cheats, no staff.
//! - **Run-prepared** (production engine): reuse the exact same username /
//!   password / save identity (no fresh random suffix), zero setup cheats
//!   including mainland hop, fail-closed prerequisite checks, then
//!   StartScript + script progress only.
//!
//! Existing default live modes are unchanged.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{watch_send_noop, Proof, Scenario, Seed, Step, StepKind, Wait};

/// Which fixture path the panel/host should apply to a resolved scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureMode {
    /// Unchanged scenario (existing `--live script_*` behavior).
    Default,
    /// Offline server-native save write (no live boot).
    Prepare,
    /// Cheat-free production replay of a prior prepare identity.
    RunPrepared,
}

/// One prepared account slot (identity + save provenance).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureAccount {
    pub username: String,
    /// Login password for the isolated test account (not a real-user secret).
    pub password: String,
    /// Absolute path to the offline-written `.sav`.
    pub sav_path: String,
    pub sav_sha256: String,
    pub sav_bytes: u64,
}

/// Durable identity written after a successful offline prepare and required for run-prepared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureIdentity {
    /// Schema version; unknown versions fail closed.
    pub version: u32,
    /// Registry scenario name (`thiever`, not `script_thiever`).
    pub scenario: String,
    /// Fixture preset id passed to the offline writer (`thiever`).
    pub fixture: String,
    /// Engine profile directory name (`main`).
    pub profile: String,
    /// Exact login accounts; run-prepared must reuse these (no re-mint).
    pub accounts: Vec<FixtureAccount>,
    /// Passphrase for the ephemeral vault blob that held the profiles.
    /// Isolated harness only — not a production vault secret.
    pub vault_passphrase: String,
    /// Wall-clock prepare completion (ms since unix epoch).
    pub prepared_at_unix_ms: u64,
    /// Optional engine git head recorded at prepare time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_git_head: Option<String>,
    /// Server root used to write the save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_root: Option<String>,
}

impl FixtureIdentity {
    pub const VERSION: u32 = 2;

    pub fn usernames(&self) -> Vec<String> {
        self.accounts.iter().map(|a| a.username.clone()).collect()
    }

    pub fn passwords(&self) -> Vec<String> {
        self.accounts.iter().map(|a| a.password.clone()).collect()
    }

    pub fn entries(&self) -> Vec<(String, String)> {
        self.accounts
            .iter()
            .map(|a| (a.username.clone(), a.password.clone()))
            .collect()
    }

    /// Fail-closed validation before a run-prepared boot.
    pub fn validate_for(&self, scenario: &str, profile_count: usize) -> Result<(), String> {
        if self.version != Self::VERSION {
            return Err(format!(
                "fixture identity version {} unsupported (need {})",
                self.version,
                Self::VERSION
            ));
        }
        if self.scenario != scenario {
            return Err(format!(
                "fixture identity scenario {:?} does not match requested {scenario:?}",
                self.scenario
            ));
        }
        if self.accounts.len() != profile_count {
            return Err(format!(
                "fixture identity has {} account(s); scenario seed needs {profile_count}",
                self.accounts.len()
            ));
        }
        if self.accounts.is_empty() {
            return Err("fixture identity requires at least one account".into());
        }
        if self.vault_passphrase.is_empty() {
            return Err("fixture identity has empty vault passphrase".into());
        }
        for (i, a) in self.accounts.iter().enumerate() {
            validate_fixture_account(i, a)?;
        }
        Ok(())
    }

    pub fn write_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create fixture dir {}: {e}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize fixture identity: {e}"))?;
        fs::write(path, format!("{json}\n"))
            .map_err(|e| format!("write fixture identity {}: {e}", path.display()))
    }

    pub fn read_from(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("read fixture identity {}: {e}", path.display()))?;
        let identity: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("parse fixture identity {}: {e}", path.display()))?;
        if identity.version != Self::VERSION {
            return Err(format!(
                "fixture identity {}: version {} unsupported (need {})",
                path.display(),
                identity.version,
                Self::VERSION
            ));
        }
        Ok(identity)
    }

    /// Copy prepared `.sav` files into an engine `data/players/<profile>/` tree.
    /// Refuses to overwrite an existing file unless `overwrite` is set.
    pub fn install_into_players_dir(
        &self,
        players_root: &Path,
        overwrite: bool,
    ) -> Result<Vec<PathBuf>, String> {
        let dir = players_root.join(&self.profile);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("create players dir {}: {e}", dir.display()))?;
        let mut out = Vec::new();
        for a in &self.accounts {
            let dest = dir.join(format!("{}.sav", a.username));
            if dest.exists() && !overwrite {
                return Err(format!(
                    "refusing to overwrite existing player save {} (pass overwrite)",
                    dest.display()
                ));
            }
            fs::copy(&a.sav_path, &dest)
                .map_err(|e| format!("copy {} -> {}: {e}", a.sav_path, dest.display()))?;
            // Re-check digest after copy.
            let bytes = fs::read(&dest).map_err(|e| format!("read {}: {e}", dest.display()))?;
            let digest = sha256_hex(&bytes);
            if digest != a.sav_sha256 {
                return Err(format!(
                    "installed sav digest mismatch for {} after copy",
                    a.username
                ));
            }
            out.push(dest);
        }
        Ok(out)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn validate_fixture_account(i: usize, a: &FixtureAccount) -> Result<(), String> {
    if a.username.trim().is_empty() || a.password.is_empty() {
        return Err(format!(
            "fixture identity account {i} has empty credentials"
        ));
    }
    if a.sav_path.trim().is_empty() || a.sav_sha256.trim().is_empty() {
        return Err(format!(
            "fixture identity account {i} missing sav path/digest"
        ));
    }
    let sav = Path::new(&a.sav_path);
    if !sav.is_file() {
        return Err(format!(
            "fixture identity account {i} sav missing: {}",
            a.sav_path
        ));
    }
    let meta = fs::metadata(sav).map_err(|e| format!("stat {}: {e}", a.sav_path))?;
    if meta.len() != a.sav_bytes {
        return Err(format!(
            "fixture identity account {i} sav size {} != recorded {}",
            meta.len(),
            a.sav_bytes
        ));
    }
    let bytes = fs::read(sav).map_err(|e| format!("read {}: {e}", a.sav_path))?;
    let digest = sha256_hex(&bytes);
    if digest != a.sav_sha256 {
        return Err(format!(
            "fixture identity account {i} sav sha256 mismatch (file changed since prepare)"
        ));
    }
    Ok(())
}

/// Default on-disk path for a prepare receipt (`~/.274bot/fixtures/<scenario>.json`).
pub fn default_fixture_path(scenario: &str) -> PathBuf {
    bot_home().join("fixtures").join(format!("{scenario}.json"))
}

/// Default directory for offline `.sav` files for a scenario.
pub fn default_fixture_sav_dir(scenario: &str) -> PathBuf {
    bot_home().join("fixtures").join(scenario)
}

/// `~/.274bot` (or `$HOME/.274bot`).
pub fn bot_home() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".274bot");
    }
    std::env::temp_dir().join("274bot-fixtures-home")
}

/// Locate `tools/harness/run_write_player_fixture.sh` from this crate or env.
pub fn harness_writer_script() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("BOT_FIXTURE_WRITER") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("BOT_FIXTURE_WRITER not a file: {}", path.display()));
    }
    // crates/scenario -> repo root
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidate = manifest
        .join("../..")
        .join("tools/harness/run_write_player_fixture.sh");
    let candidate = candidate.canonicalize().unwrap_or(candidate);
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err(format!(
        "offline fixture writer not found at {} (set BOT_FIXTURE_WRITER)",
        candidate.display()
    ))
}

/// Offline writer preset id for a registered scenario name.
/// `thiever` keeps its existing preset; the owned-plant lifecycle reuses the
/// prepared mainland `thiever` world state, with its macro-event injection
/// post-Start. Unknown names stay fail-closed.
pub fn fixture_preset_for(scenario: &str) -> Result<&'static str, String> {
    match scenario {
        "thiever" | "strange_plant_owned" => Ok("thiever"),
        other => Err(format!(
            "offline prepare has no server-native preset for {other} yet (known: thiever, strange_plant_owned)"
        )),
    }
}

/// Options for an offline prepare of one scenario.
#[derive(Debug, Clone)]
pub struct OfflinePrepareOpts {
    pub scenario: String,
    pub fixture_preset: String,
    pub profile: String,
    pub server_root: PathBuf,
    pub identity_path: PathBuf,
    pub sav_dir: PathBuf,
    pub usernames: Vec<String>,
    pub passwords: Vec<String>,
    pub vault_passphrase: String,
    pub overwrite: bool,
}

fn spawn_fixture_writer(
    writer: &Path,
    user: &str,
    opts: &OfflinePrepareOpts,
    sav_path: &Path,
    receipt_path: &Path,
) -> Result<(), String> {
    if sav_path.exists() && !opts.overwrite {
        return Err(format!(
            "refusing to overwrite existing sav {} without overwrite",
            sav_path.display()
        ));
    }
    let mut cmd = Command::new(writer);
    cmd.arg("--username")
        .arg(user)
        .arg("--output")
        .arg(sav_path)
        .arg("--receipt")
        .arg(receipt_path)
        .arg("--fixture")
        .arg(&opts.fixture_preset)
        .arg("--profile")
        .arg(&opts.profile)
        .arg("--server-root")
        .arg(&opts.server_root);
    if opts.overwrite {
        cmd.arg("--overwrite");
    }
    let output = cmd
        .output()
        .map_err(|e| format!("spawn fixture writer {}: {e}", writer.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "fixture writer failed for {user} (status {:?}):\n{stderr}\n{stdout}",
            output.status.code()
        ));
    }
    Ok(())
}

fn parse_fixture_receipt(
    receipt_path: &Path,
) -> Result<(String, u64, Option<String>, Option<String>), String> {
    let receipt_raw = fs::read_to_string(receipt_path)
        .map_err(|e| format!("read receipt {}: {e}", receipt_path.display()))?;
    let receipt: serde_json::Value = serde_json::from_str(&receipt_raw)
        .map_err(|e| format!("parse receipt {}: {e}", receipt_path.display()))?;
    let sha = receipt
        .get("sav_sha256")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("receipt missing sav_sha256: {}", receipt_path.display()))?
        .to_string();
    let bytes = receipt
        .get("sav_bytes")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| format!("receipt missing sav_bytes: {}", receipt_path.display()))?;
    let provenance = if let Some(prov) = receipt.get("provenance") {
        (
            prov.get("engine_git_head")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            prov.get("server_root")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        )
    } else {
        (None, None)
    };
    Ok((sha, bytes, provenance.0, provenance.1))
}

fn prepare_fixture_account(
    writer: &Path,
    user: &str,
    pass: &str,
    opts: &OfflinePrepareOpts,
) -> Result<(FixtureAccount, Option<String>, Option<String>), String> {
    let sav_path = opts.sav_dir.join(format!("{user}.sav"));
    let receipt_path = opts.sav_dir.join(format!("{user}.receipt.json"));
    spawn_fixture_writer(writer, user, opts, &sav_path, &receipt_path)?;
    let (sha, bytes, engine_head, server_root) = parse_fixture_receipt(&receipt_path)?;
    let account = FixtureAccount {
        username: user.to_lowercase(),
        password: pass.to_string(),
        sav_path: sav_path
            .canonicalize()
            .unwrap_or(sav_path)
            .display()
            .to_string(),
        sav_sha256: sha,
        sav_bytes: bytes,
    };
    Ok((account, engine_head, server_root))
}

fn validate_offline_opts(opts: &OfflinePrepareOpts) -> Result<(), String> {
    if opts.usernames.is_empty() {
        return Err("offline prepare needs at least one username".into());
    }
    if opts.usernames.len() != opts.passwords.len() {
        return Err("username/password length mismatch".into());
    }
    if opts.vault_passphrase.is_empty() {
        return Err("vault passphrase required for identity vault mint".into());
    }
    Ok(())
}

/// Run the offline server-native writer for each account and write the identity receipt.
pub fn prepare_offline_fixture(opts: OfflinePrepareOpts) -> Result<FixtureIdentity, String> {
    validate_offline_opts(&opts)?;
    let writer = harness_writer_script()?;
    fs::create_dir_all(&opts.sav_dir)
        .map_err(|e| format!("create sav dir {}: {e}", opts.sav_dir.display()))?;

    let mut accounts = Vec::with_capacity(opts.usernames.len());
    let mut engine_git_head = None;
    let mut server_root_recorded = None;

    for (user, pass) in opts.usernames.iter().zip(opts.passwords.iter()) {
        let (account, engine_head, server_root) =
            prepare_fixture_account(&writer, user, pass, &opts)?;
        if engine_git_head.is_none() {
            engine_git_head = engine_head;
        }
        if server_root_recorded.is_none() {
            server_root_recorded = server_root;
        }
        accounts.push(account);
    }

    let prepared_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let identity = FixtureIdentity {
        version: FixtureIdentity::VERSION,
        scenario: opts.scenario,
        fixture: opts.fixture_preset,
        profile: opts.profile,
        accounts,
        vault_passphrase: opts.vault_passphrase,
        prepared_at_unix_ms,
        engine_git_head,
        server_root: server_root_recorded.or_else(|| Some(opts.server_root.display().to_string())),
    };
    identity.write_to(&opts.identity_path)?;
    Ok(identity)
}

/// Rewrite `scenario` for [`FixtureMode::RunPrepared`].
/// [`FixtureMode::Default`] returns the scenario unchanged.
/// [`FixtureMode::Prepare`] is offline-only and must not be applied to a live scenario.
pub fn apply_fixture_mode(scenario: Scenario, mode: FixtureMode) -> Result<Scenario, String> {
    match mode {
        FixtureMode::Default => Ok(scenario),
        FixtureMode::Prepare => Err(format!(
            "scenario {:?}: FixtureMode::Prepare is offline-only (use prepare_offline_fixture / --prepare-fixture); refusing live cheat prepare",
            scenario.name
        )),
        FixtureMode::RunPrepared => as_run_prepared(scenario),
    }
}

/// Collect durable world proofs a run-prepared boot must observe before Start.
pub fn fixture_prereqs_of(scenario: &Scenario) -> Vec<Proof> {
    if let Some(rows) = scenario.settings.fixture_prereqs {
        return rows.to_vec();
    }
    let start = start_script_index(scenario).unwrap_or(scenario.steps.len());
    scenario.steps[..start]
        .iter()
        .filter_map(|step| match step.wait.arm {
            Proof::Arrived { .. }
            | Proof::ArrivedNear { .. }
            | Proof::Stat { .. }
            | Proof::Item { .. }
            | Proof::ItemId { .. }
            | Proof::EquipmentId { .. }
            | Proof::BankItem { .. }
            | Proof::BankItemId { .. }
            | Proof::SideTabAvailable { .. }
            | Proof::Varp { .. }
            | Proof::VarpExact { .. }
            | Proof::TutorialClosed => Some(step.wait.arm),
            _ => None,
        })
        .collect()
}

fn start_script_index(scenario: &Scenario) -> Option<usize> {
    scenario
        .steps
        .iter()
        .position(|s| matches!(s.kind, StepKind::StartScript))
}

fn ack_steps(prereqs: &[Proof]) -> Vec<Step> {
    prereqs
        .iter()
        .copied()
        .map(|arm| Step {
            name: "acknowledge prepared fixture state",
            kind: StepKind::Perform {
                send: Box::new(watch_send_noop),
            },
            wait: Wait {
                arm,
                budget_ticks: 200,
            },
        })
        .collect()
}

/// Production run-prepared: no mainland/setup cheats; fail-closed prereq gates;
/// then StartScript and the original post-start progress steps only.
pub fn as_run_prepared(mut scenario: Scenario) -> Result<Scenario, String> {
    let start = start_script_index(&scenario).ok_or_else(|| {
        format!(
            "scenario {:?} has no StartScript; run-prepared needs a catalog script scenario",
            scenario.name
        )
    })?;
    let prereqs = fixture_prereqs_of(&scenario);
    if prereqs.is_empty() {
        return Err(format!(
            "scenario {:?} has no fixture prerequisites to gate run-prepared",
            scenario.name
        ));
    }
    let post = scenario.steps.split_off(start);
    scenario.steps = ack_steps(&prereqs);
    scenario.steps.extend(post);
    scenario.seed = Seed {
        profiles: scenario.seed.profiles,
        mainland: false,
    };
    scenario.settings.require_mainland_base = false;
    scenario.settings.nav.engine_speed_ms = None;
    scenario.settings.sustains.clear();
    // Script progress proof stays as the scenario's original terminal proof.
    Ok(scenario)
}

/// Whether any remaining step still issues a driver cheat / mainland-style seed.
pub fn run_prepared_has_setup_cheats(scenario: &Scenario) -> bool {
    if scenario.seed.mainland || scenario.settings.require_mainland_base {
        return true;
    }
    if scenario.settings.nav.engine_speed_ms.is_some() {
        return true;
    }
    if !scenario.settings.sustains.is_empty() {
        return true;
    }
    let start = start_script_index(scenario).unwrap_or(scenario.steps.len());
    scenario.steps[..start].iter().any(|step| match &step.kind {
        // After as_run_prepared, pre-Start steps are no-op ack observes only.
        StepKind::Perform { .. } => !step.name.starts_with("acknowledge prepared"),
        StepKind::Repeat { .. }
        | StepKind::NativeSeedDeposit { .. }
        | StepKind::DrainDialogs { .. }
        | StepKind::Relog => true,
        _ => false,
    })
}
