//! Test-only orchestration for a file scenario. The slot still owns its VM.

mod actions;
mod barrier;
mod contracts;
mod fixtures;
mod packets;
mod plan;
mod role;
mod surface;

pub use surface::authoring_definitions;

pub(crate) use plan::{in_walk_ground, walk_door};
pub use plan::{FileOptions, FilePlan, FileSource};
pub(crate) use role::{OwnerInputs, Role, WalkObservation, WalkSend, WalkTrace};

use std::{
    fs,
    io::Write,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

pub use scenario::RunnerStatus;
use serde_json::{json, Value};
use vault::Profile;

use crate::Play;

#[derive(Clone, Copy)]
pub(crate) struct FileDispatch<'a> {
    pub(crate) run: &'a FileRun,
    pub(crate) role: &'a Role,
    pub(crate) source: Option<(u64, u64, u64)>,
}

/// Basename of the atomic File runner receipt in the selected evidence directory.
pub const FILE_RECEIPT_NAME: &str = "scenario-file-receipt.json";

const MAX_SIGNALS: usize = 4096;
static NEXT_PLAN: AtomicU64 = AtomicU64::new(1);
const RETIREMENT_OBSERVE_CAP: Duration = Duration::from_secs(12);
/// LD2 §2.5 proposed own-work target for one fleet fence attempt.
const FENCE_OWN_WORK_TARGET: Duration = Duration::from_millis(1);

/// Diagnostic fence-attempt counters for the receipt (T35).
#[derive(Default)]
struct FenceStats {
    attempts: AtomicU64,
    busy: AtomicU64,
    overrun: AtomicU64,
    max_hold_ns: AtomicU64,
    published_hold_ns: OnceLock<u64>,
}

#[derive(Clone)]
pub struct FileRun(Arc<Run>);

struct Run {
    id: u64,
    plan: Box<plan::Plan>,
    deadline: Instant,
    roles: Vec<Role>,
    fixtures: OnceLock<fixtures::FixtureDefinitions>,
    failure: OnceLock<String>,
    fence_attempt: OnceLock<Instant>,
    retirement_started: OnceLock<Instant>,
    fence: FenceStats,
    signals: parking_lot::Mutex<std::collections::BTreeMap<String, u16>>,
    receipt: OnceLock<Value>,
}

impl FileRun {
    pub fn new(plan: FilePlan, accounts: &[String]) -> Result<Self, String> {
        if accounts.len() != plan.role_count() {
            return Err("scenario account roster does not match the role roster".into());
        }
        if !distinct_accounts(accounts) {
            return Err("scenario requires a distinct account for each role".into());
        }
        let id = NEXT_PLAN
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| "scenario plan identities exhausted")?;
        let deadline = Instant::now()
            .checked_add(plan.deadline())
            .ok_or("scenario deadline overflow")?;
        let plan = plan.0;
        let roles = build_roles(&plan, accounts);
        Ok(Self(Arc::new(Run {
            id,
            plan,
            deadline,
            roles,
            fixtures: OnceLock::new(),
            failure: OnceLock::new(),
            signals: parking_lot::Mutex::default(),
            fence_attempt: OnceLock::new(),
            retirement_started: OnceLock::new(),
            fence: FenceStats::default(),
            receipt: OnceLock::new(),
        })))
    }

    pub fn status(&self) -> RunnerStatus {
        let run = &self.0;
        run.advance();
        if let Some(receipt) = run.receipt.get() {
            if receipt["outcome"] == "PASS" {
                return RunnerStatus::Passed;
            }
            return RunnerStatus::Failed(
                receipt["failure"]
                    .as_str()
                    .unwrap_or("scenario failed")
                    .to_owned(),
            );
        }
        if run.retirement_started.get().is_some() {
            // The fleet fence or a failure started owned retirement; the
            // verdict waits for every role's Stop, logout and the receipt.
            return RunnerStatus::Retiring;
        }
        if run.roles.iter().all(Role::not_started) {
            RunnerStatus::Seeding
        } else {
            RunnerStatus::Running {
                step: run.roles.iter().filter(|role| role.ready()).count(),
                total: run.roles.len(),
            }
        }
    }

    pub fn receipt(&self) -> Option<Value> {
        self.0.receipt.get().cloned()
    }

    pub(crate) fn role(&self, account: &str) -> Option<&Role> {
        self.0.roles.iter().find(|role| role.account() == account)
    }

    pub fn pending_shots(&self) -> Vec<FileShotRequest> {
        self.0.roles.iter().filter_map(Role::pending_shot).collect()
    }

    pub fn complete_shot(
        &self,
        request: &FileShotRequest,
        presented_tick: u64,
        output: Result<std::path::PathBuf, String>,
    ) -> Result<(), String> {
        let result = if request.plan_id != self.0.id {
            Err("capture request belongs to a different File plan".into())
        } else if let Some(role) = self.role(&request.account) {
            role.complete_shot(request, presented_tick, output)
        } else {
            Err("capture role is unavailable".into())
        };
        if let Err(error) = &result {
            if self.0.receipt.get().is_none() {
                self.0.fail(format!("capture completion refused: {error}"));
            }
        }
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileShotRequest {
    pub id: u64,
    pub account: String,
    pub label: String,
    pub session: u64,
    pub tick: u64,
    plan_id: u64,
}

impl Play {
    pub fn attach_file_scenario(&mut self, run: FileRun) -> Result<(), String> {
        let profile = self
            .connection
            .profile()
            .filter(|profile| run.0.plan.provenance.matches(profile))
            .ok_or("File plan provenance does not match this Play's guarded profile")?;
        if self.harness.file_scenario.get().is_some() || run.0.fixtures.get().is_some() {
            return Err("file scenario already attached".into());
        }
        if run
            .0
            .roles
            .iter()
            .any(|role| !self.slots.profiles.contains_key(role.account()))
        {
            return Err("file scenario role account is not owned by this Play".into());
        }
        let fixtures = run.0.plan.load_fixtures(profile)?;
        let _admission = self
            .scripting
            .script_start_hold
            .lock()
            .map_err(|_| "script start admission lock poisoned")?;
        run.0
            .fixtures
            .set(fixtures)
            .map_err(|_| "file scenario already attached")?;
        self.harness
            .file_scenario
            .set(run)
            .map_err(|_| "Play already owns a file scenario".into())
    }

    /// The generic File Start/link helper (LD2 §3.5, §10.1): remember each
    /// role's profile, attach the run, then spawn and arm one slot per role.
    /// Each role's existing slot pump performs its own Start; this helper
    /// neither starts a VM nor owns a lifecycle.
    pub fn link_file_scenario(
        &mut self,
        run: FileRun,
        profiles: Vec<Profile>,
    ) -> Result<(), String> {
        if profiles.len() != run.0.roles.len()
            || run.0.roles.iter().any(|role| !has_profile(role, &profiles))
        {
            return Err("File link profiles do not match the role accounts".into());
        }
        for profile in &profiles {
            self.remember_profile(profile.clone());
        }
        self.attach_file_scenario(run)?;
        let mut arms = Vec::with_capacity(profiles.len());
        for profile in profiles {
            let arm = crate::SlotArm::new(profile.uid, false);
            self.try_spawn_slot(profile, None, None, Some(Arc::clone(&arm)))?;
            arms.push(arm);
        }
        for arm in arms {
            arm.arm_explicit_login();
        }
        Ok(())
    }
}

/// One prepared File run and the accounts its role slots log in as. The
/// headless scenario test runner, panel-play and tui-play build it the same way.
pub struct FileLaunch {
    pub run: FileRun,
    pub accounts: Vec<String>,
    pub name: String,
    pub settings: scenario::ScenarioSettings,
}

impl FileLaunch {
    pub fn prepare(
        options: FileOptions,
        profile: &crate::ProfileSelection,
        headed: bool,
    ) -> Result<Self, String> {
        let plan = FilePlan::load(options, profile, headed)?;
        let name = plan.name().to_owned();
        let settings = plan.settings().clone();
        let accounts = plan.mint_accounts();
        let run = FileRun::new(plan, &accounts)?;
        Ok(Self {
            run,
            accounts,
            name,
            settings,
        })
    }
}

/// The terminal observation of a linked File run.
pub struct FileTerminal {
    pub status: RunnerStatus,
    pub receipt: Value,
    /// Whether [`RunnerStatus::Retiring`] was observed before the verdict.
    pub retiring_observed: bool,
}

impl FileRun {
    /// Poll this run until its receipt exists. The receipt, and so `Passed`,
    /// exists only after every role's owned Stop, requested logout and the
    /// durable write (`Run::advance`); `Retiring` covers that interval.
    pub fn await_terminal(
        &self,
        deadline: Duration,
        poll: Duration,
    ) -> Result<FileTerminal, String> {
        let started = Instant::now();
        let mut retiring_observed = false;
        loop {
            let status = self.status();
            match status {
                RunnerStatus::Retiring => retiring_observed = true,
                RunnerStatus::Passed | RunnerStatus::Failed(_) => {
                    let receipt = self
                        .receipt()
                        .ok_or("File run reached a terminal status without a receipt")?;
                    return Ok(FileTerminal {
                        status,
                        receipt,
                        retiring_observed,
                    });
                }
                RunnerStatus::Seeding | RunnerStatus::Running { .. } => {}
            }
            if started.elapsed() >= deadline {
                return Err(format!(
                    "File run status did not become terminal within {deadline:?}"
                ));
            }
            std::thread::sleep(poll);
        }
    }
}

impl Run {
    fn fail(&self, failure: impl Into<String>) {
        self.failure.get_or_init(|| {
            let _ = self.retirement_started.set(Instant::now());
            for role in &self.roles {
                role.revoke();
            }
            failure.into()
        });
    }

    fn check_deadline(&self) -> bool {
        if Instant::now() >= self.deadline {
            self.fail("whole-run deadline expired");
        }
        self.failure.get().is_none()
    }

    fn advance(&self) {
        if self.receipt.get().is_some() {
            return;
        }
        if self.check_deadline()
            && self.roles.iter().all(Role::ready)
            && self.retirement_started.get().is_none()
        {
            self.attempt_fence();
        }
        let timeout = self
            .retirement_started
            .get()
            .is_some_and(|at| at.elapsed() >= RETIREMENT_OBSERVE_CAP)
            && !self.roles.iter().all(Role::stopped);
        if timeout {
            self.fail("owned retirement exceeded its observation cap");
        }
        let tail_expired = Instant::now() >= self.deadline && self.roles.iter().all(Role::stopped);
        if !self.roles.iter().all(Role::done) && !timeout && !tail_expired {
            return;
        }
        self.receipt.get_or_init(|| self.finish_receipt(timeout));
    }

    /// One try-only fleet fence attempt; its outcome lands in the diagnostic counters.
    fn attempt_fence(&self) {
        self.fence_attempt.get_or_init(Instant::now);
        // Try-only; no slot work, source drain, output, or Stop in this hold.
        // The 1 ms own-work target is diagnostic (LD2 §2.5): an overrun
        // before the first publication defers, never fixes F.
        let started = Instant::now();
        self.fence.attempts.fetch_add(1, Ordering::Relaxed);
        let outcome = with_boundaries(&self.roles, || {
            if started.elapsed() > FENCE_OWN_WORK_TARGET {
                return FenceOutcome::Overrun;
            }
            if !(self.check_deadline() && self.roles.iter().all(Role::ready)) {
                return FenceOutcome::NotReady;
            }
            if !self.roles.iter().any(Role::gameplay_matched) {
                self.fail("the sealed fleet admitted no gameplay check");
                return FenceOutcome::NotReady;
            }
            for role in &self.roles {
                role.publish_fence();
            }
            let _ = self.retirement_started.set(Instant::now());
            FenceOutcome::Published
        });
        let held = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        match outcome {
            None => {
                self.fence.busy.fetch_add(1, Ordering::Relaxed);
            }
            Some(FenceOutcome::Overrun) => {
                self.fence.overrun.fetch_add(1, Ordering::Relaxed);
            }
            Some(FenceOutcome::Published) => {
                let _ = self.fence.published_hold_ns.set(held);
            }
            Some(FenceOutcome::NotReady) => {}
        }
        self.fence.max_hold_ns.fetch_max(held, Ordering::Relaxed);
    }

    /// The verdict receipt; it is also written to the evidence directory when one is set.
    fn finish_receipt(&self, timeout: bool) -> Value {
        if !self.roles.iter().all(Role::resolved) {
            self.fail("one or more role retirements remain unresolved");
        }
        self.check_deadline();
        let failure = self.failure.get().map(String::as_str);
        let mut receipt = json!({
            "format": "luau-file-scenario/v1",
            "plan_id": self.id,
            "scenario": self.plan.scenario.name,
            "case": self.plan.scenario.case,
            "profile_provenance": self.plan.provenance,
            "fixture_definition_sha256": self.fixtures.get().map(fixtures::FixtureDefinitions::artifact_sha256),
            "quiesce_policy": self.plan.scenario.quiesce,
            "subject": self.plan.scenario.subject,
            "visual": {
                "profile": self.plan.scenario.visual,
                "images_written": self.plan.scenario.write_images,
            },
            "fence_attempted": self.fence_attempt.get().is_some(),
            "fence": {
                "attempts": self.fence.attempts.load(Ordering::Relaxed),
                "deferred_busy": self.fence.busy.load(Ordering::Relaxed),
                "deferred_overrun": self.fence.overrun.load(Ordering::Relaxed),
                "published_hold_ns": self.fence.published_hold_ns.get(),
                "max_attempt_ns": self.fence.max_hold_ns.load(Ordering::Relaxed),
                "own_work_target_ns": FENCE_OWN_WORK_TARGET.as_nanos() as u64,
                "policy": "diagnostic; latency alone never fails the run",
            },
            "author_limits": self.plan.scenario.limits,
            "retirement_observation_expired": timeout,
            "roles": self.roles.iter().map(Role::receipt).collect::<Vec<_>>(),
            "outcome": if failure.is_none() { "PASS" } else { "FAIL" },
            "failure": failure,
        });
        if let Some(dir) = &self.plan.evidence {
            if let Err(error) = self.write_receipt(dir, &receipt) {
                self.fail(format!("scenario receipt write: {error}"));
                receipt["outcome"] = json!("FAIL");
                receipt["failure"] = json!(self.failure.get());
                receipt["receipt_write_error"] = json!(error);
            }
        }
        receipt
    }

    /// Stage the receipt and rename it into place; the staged file never survives a refused write.
    fn write_receipt(&self, dir: &std::path::Path, receipt: &Value) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|err| err.to_string())?;
        let staging = dir.join("scenario-file-receipt.tmp");
        let target = dir.join(FILE_RECEIPT_NAME);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
            .map_err(|err| err.to_string())?;
        serde_json::to_writer_pretty(&mut file, receipt).map_err(|err| err.to_string())?;
        file.write_all(b"\n")
            .and_then(|()| file.sync_all())
            .map_err(|err| err.to_string())?;
        if self.failure.get().is_none() && Instant::now() >= self.deadline {
            fs::remove_file(&staging).map_err(|err| err.to_string())?;
            return Err("whole-run deadline expired during receipt write".into());
        }
        fs::rename(staging, target).map_err(|err| err.to_string())
    }
}

/// Whether every account is non-empty and distinct, ignoring ASCII case.
fn distinct_accounts(accounts: &[String]) -> bool {
    let mut unique = std::collections::BTreeSet::new();
    accounts
        .iter()
        .all(|account| !account.is_empty() && unique.insert(account.to_ascii_lowercase()))
}

/// One role per plan role, paired with its account.
fn build_roles(plan: &plan::Plan, accounts: &[String]) -> Vec<Role> {
    plan.scenario
        .roles
        .iter()
        .zip(accounts)
        .enumerate()
        .map(|(index, ((name, options), account))| {
            Role::new(index as u64 + 1, name, account, options.clone())
        })
        .collect()
}

/// Whether the plan's profiles include the role's account.
fn has_profile(role: &Role, profiles: &[Profile]) -> bool {
    profiles.iter().any(|p| p.username == role.account())
}

enum FenceOutcome {
    Published,
    Overrun,
    NotReady,
}

/// Try each role boundary once in role order; `None` when one is busy, with
/// every acquired guard released in reverse order on return.
fn with_boundaries<R>(roles: &[Role], publish: impl FnOnce() -> R) -> Option<R> {
    if let Some((role, rest)) = roles.split_first() {
        let _boundary = role.try_boundary()?;
        with_boundaries(rest, publish)
    } else {
        Some(publish())
    }
}
