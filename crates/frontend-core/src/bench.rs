//! The opt-in memory benchmark (`memory-profile`, `BOT_MEMORY_N`): its
//! configuration, the benchmark run over a play session, the startup marks
//! and the per-frame timer the panel records.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::launch::ProfileClass;
use crate::OperatorSession;

/// Which slots draw during a benchmark run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderPolicy {
    /// Members may draw; focus rotates every 30 s.
    RotatingAll,
    /// Fixed focus 0, only the selected slot draws.
    FixedOne,
    /// Fixed focus 0 at full rate; the others simulate only.
    FocusedOne,
    /// Fixed focus 0 at full rate; the others paint at 1 fps.
    FocusedPlusBackground,
    /// The panel `stress50` wall: one drawing head, 49 simulation-only slots.
    Stress50,
    /// The panel `stress50_full` wall: every member draws at full rate.
    Stress50Full,
}

impl RenderPolicy {
    fn from_host(policy: host_play::memory::RenderPolicy) -> Self {
        use host_play::memory::RenderPolicy as P;
        match policy {
            P::RotatingAll => Self::RotatingAll,
            P::FixedOne => Self::FixedOne,
            P::FocusedOne => Self::FocusedOne,
            P::FocusedPlusBackground => Self::FocusedPlusBackground,
            P::Stress50 => Self::Stress50,
            P::Stress50Full => Self::Stress50Full,
        }
    }
}

/// Which benchmark workload runs on the prepared slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Workload {
    /// Unseeded idle slots.
    Idle,
    /// Idle slots with the seeded-idle setup.
    SeededIdle,
    /// Active slots running the selected scenario.
    Active,
    /// Slots that repeatedly start and stop the selected scenario.
    Lifecycle,
}

impl Workload {
    fn from_host(workload: host_play::memory::Workload) -> Self {
        use host_play::memory::Workload as W;
        match workload {
            W::Idle => Self::Idle,
            W::SeededIdle => Self::SeededIdle,
            W::Active => Self::Active,
            W::Lifecycle => Self::Lifecycle,
        }
    }
}

/// The benchmark configuration read from the environment.
#[derive(Debug)]
pub struct BenchConfig(Box<host_play::memory::Config>);

impl BenchConfig {
    /// The configuration `BOT_MEMORY_*` asks for, if the benchmark is on.
    pub fn from_env() -> Result<Option<Self>, BenchError> {
        host_play::memory::Config::from_env()
            .map(|config| config.map(|c| Self(Box::new(c))))
            .map_err(|error| BenchError(BenchStep::Config(error)))
    }
}

/// Apply explicit, hook-free timing inputs before any benchmark slot starts.
#[cfg(feature = "render-diagnostics")]
pub fn configure_render_calibration() -> Result<bool, BenchError> {
    let inputs = host_play::render_calibration::configure_from_env()
        .map_err(|error| BenchError(BenchStep::RenderCalibration(error.to_string())))?;
    if let Some(inputs) = inputs {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Info,
            "PROVISIONAL render calibration: {inputs:?}"
        );
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Why a benchmark step failed: the sentence `host-play` reports for that
/// step. Callers show it; the step stays private.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct BenchError(BenchStep);

/// The benchmark step that failed, with `host-play`'s sentence.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum BenchStep {
    /// The `BOT_MEMORY_*` environment is invalid.
    #[error("{0}")]
    Config(String),
    /// The profile is not a live local one.
    #[error("{0}")]
    LiveRequired(String),
    /// Preparing the run's vault and names failed.
    #[error("{0}")]
    Prepare(String),
    /// Seeding the run's navigation failed.
    #[error("{0}")]
    SeedNav(String),
    /// The observation run failed (already recorded per slot).
    #[error("{0}")]
    Run(String),
    /// Explicit provisional rendering inputs are invalid or were applied late.
    #[cfg(feature = "render-diagnostics")]
    #[error("{0}")]
    RenderCalibration(String),
}

/// Refuse a benchmark run against a profile that is not a live local one.
pub fn require_live_benchmark(class: ProfileClass) -> Result<(), BenchError> {
    host_play::memory::require_live_benchmark(class.to_host())
        .map_err(|error| BenchError(BenchStep::LiveRequired(error)))
}

/// One benchmark run: its temporary vault, minted names and render policy.
pub struct BenchRun(Box<host_play::memory::Run>);

impl BenchRun {
    /// Prepare the run's vault and profile rows in `core`'s bound state root,
    /// joined to the live `server` profile. `frontend` is `"panel"` or `"tui"`.
    pub fn prepare_in<Io>(
        core: &OperatorSession<Io>,
        config: BenchConfig,
        frontend: &'static str,
        server: &str,
    ) -> Result<Self, BenchError> {
        let local_state = core.local_state().cloned().ok_or_else(|| {
            BenchError(BenchStep::Prepare(
                "benchmark: local state is not open".into(),
            ))
        })?;
        host_play::memory::Run::prepare_unseeded_with_state(
            *config.0,
            frontend,
            local_state,
            server,
        )
        .map(|run| Self(Box::new(run)))
        .map_err(|error| BenchError(BenchStep::Prepare(error)))
    }

    /// The run's minted profile names.
    pub fn names(&self) -> &[String] {
        &self.0.names
    }

    /// The run's temporary vault.
    pub fn vault(&self) -> &Path {
        &self.0.vault
    }

    /// The run's vault passphrase.
    pub fn passphrase(&self) -> &str {
        &self.0.pass
    }

    /// Which slots draw.
    pub fn render_policy(&self) -> RenderPolicy {
        RenderPolicy::from_host(self.0.render_policy)
    }

    /// The workload selected for this run.
    pub fn workload(&self) -> Workload {
        Workload::from_host(self.0.config.workload)
    }

    /// The index of the name to focus now.
    pub fn focus_index(&self) -> usize {
        self.0.focus_index()
    }

    /// Seed the run's navigation from `core`'s play session.
    pub fn bind_seed_nav<Io>(&self, core: &OperatorSession<Io>) -> Result<(), BenchError> {
        self.0
            .bind_seed_nav(host_play::memory::SeedNav::FromPlay {
                world: core.nav_world(),
                obj_names: core.obj_names(),
                map_members: core.map_members(),
            })
            .map_err(|error| BenchError(BenchStep::SeedNav(error)))
    }

    /// Next benchmark poll when the frontend otherwise waits for input.
    pub fn next_poll_deadline(&self, now: std::time::Instant) -> std::time::Instant {
        self.0.next_poll_deadline(now)
    }

    /// Advance the run against `core`'s play session: `Ok(true)` once the
    /// observation completed; without a play session nothing happens. The
    /// run reads the script lines `core`'s last poll took (it drains them).
    pub fn poll<Io>(&mut self, core: &OperatorSession<Io>) -> Result<bool, BenchError> {
        match core.play() {
            Some(play) => {
                self.0.observe_script_lines(core.script_lines());
                self.0
                    .poll(play)
                    .map_err(|error| BenchError(BenchStep::Run(error)))
            }
            None => Ok(false),
        }
    }

    /// Include real headed IO samples without sampling on every UI frame.
    #[cfg(feature = "render-diagnostics")]
    pub fn poll_with_render_samples<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        sample: impl FnMut(&str) -> Option<serde_json::Value>,
    ) -> Result<bool, BenchError> {
        match core.play() {
            Some(play) => self
                .0
                .poll_with_render_samples(play, sample)
                .map_err(|error| BenchError(BenchStep::Run(error))),
            None => Ok(false),
        }
    }

    /// Put a test run at the terminal observation boundary without a live server.
    #[cfg(any(test, feature = "test-support"))]
    pub fn finish_for_test(&mut self) {
        self.0.finish_for_test();
    }
}

/// Read the actual mailbox, input latches, renderer statistics and Play wake pair.
#[cfg(feature = "render-diagnostics")]
pub fn sample_render_head<Io>(
    core: &OperatorSession<Io>,
    name: &str,
    input: &crate::surface::SlotInput,
    mailbox: &crate::surface::FrameBuf,
) -> Option<serde_json::Value> {
    let stats = mailbox.fair_stats()?;
    let wake = core.play()?.slot_wake_snapshot(name)?;
    Some(serde_json::json!({
        "identity": format!("{:?}", stats.identity()),
        "slot": stats.identity().slot().incarnation().get(),
        "head_generation": stats.identity().generation().get(),
        "identity_matches": mailbox.head() == Some(stats.identity()),
        "backend": format!("{:?}", stats.backend()),
        "mailbox_generation": mailbox.generation(),
        "requested_focus": input.render_focused(),
        "full_rate": input.full_rate(),
        "applied_focus": stats.render_focused(),
        "focus_applications": stats.focus_applications(),
        "wake_writes": wake.successful_writes(),
        "wake_drained_bytes": wake.drained_bytes(),
        "busy_paints": stats.busy_paints(),
        "granted_paints": stats.granted_paints(),
        "scene_consumes": stats.scene_consumes(),
        "rebuilt_scenes": stats.rebuilt_scenes(),
        "scene_releases": stats.scene_releases(),
        "has_valid_scene": stats.has_valid_scene(),
        "scene_progress": format!("{:?}", stats.scene_progress()),
        "skipped_due_opportunities": stats.skipped_due_opportunities(),
        "due_skip_streak": stats.due_skips(),
        "max_due_skips": stats.max_due_skips(),
        "expiry_events": stats.expiry_events(),
        "max_publication_to_notice_ns": stats.max_publication_to_notice().as_nanos(),
        "max_notice_to_wake_ns": stats.max_notice_to_wake().as_nanos(),
        "max_wake_to_consume_ns": stats.max_wake_to_consume().as_nanos(),
        "max_grant_to_consume_ns": stats.max_grant_to_consume().as_nanos(),
        "max_scene_lease_ns": stats.max_scene_lease_time().as_nanos(),
        "max_scene_consume_gap_ns": stats.max_scene_consume_gap().as_nanos(),
        "last_scene_age_ns": stats.last_scene_consume_at().map(|at| at.elapsed().as_nanos()),
        "counter_scope": "head lifetime",
    }))
}

#[cfg(test)]
mod tests {
    use super::{BenchConfig, BenchRun};
    use crate::session::OperatorSession;
    use host_play::{
        local_state::{LocalStateService, StateRoot},
        memory::{Config, Workload},
        run_with_io, InstancePermit, PlayOptions, Transport,
    };
    use std::{
        fs,
        sync::{LazyLock, Mutex},
        time::Duration,
    };
    use vault::Vault;

    static ENV_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct EnvRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);

    impl EnvRestore {
        fn set(values: &[(&'static str, &'static str)]) -> Self {
            let old = values
                .iter()
                .map(|(key, _)| (*key, std::env::var_os(key)))
                .collect();
            for (key, value) in values {
                std::env::set_var(key, value);
            }
            Self(old)
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (key, value) in self.0.drain(..) {
                if let Some(value) = value {
                    std::env::set_var(key, value);
                } else {
                    std::env::remove_var(key);
                }
            }
        }
    }

    fn empty_play() -> host_play::Play {
        run_with_io(
            &PlayOptions {
                host: "127.0.0.1".into(),
                transport: Transport::Tcp,
                port: 43594,
                cache_dir: "/tmp".into(),
                lowmem: true,
                mainland: false,
            },
            vec![],
            |_| (None, None),
            |_, _, _| {},
        )
    }

    #[test]
    fn bench_poll_forwards_script_lines_to_the_q4_run() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvRestore::set(&[
            ("BOT_MEMORY_SCENARIO", "accountleveler_listener_probe"),
            ("BOT_MEMORY_Q4_LISTENER", "1"),
            ("BOT_MEMORY_Q4_CELL", "busy_bank_65_row_sampling"),
        ]);
        let config = BenchConfig(Box::new(Config {
            n: 1,
            workload: Workload::Active,
            warmup: Duration::from_secs(1),
            observe: Duration::from_secs(1),
            teardown: Duration::from_secs(1),
        }));
        let base =
            std::env::temp_dir().join(format!("frontend-core-bench-lines-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let mut core = OperatorSession::<()>::new(InstancePermit::SkipLock);
        core.set_spawn_workers(false);
        let state_root = StateRoot::new(base.join("state"));
        core.bind_local_state(LocalStateService::open_process(state_root));
        let mut bench = BenchRun::prepare_in(&core, config, "panel", "bench-server").unwrap();
        let name = bench.names()[0].clone();
        let vault_path = base.join("vault");
        let vault = Vault::create(&vault_path, "bench-wiring-test").unwrap();
        core.start(vault, empty_play());
        core.set_script_lines_for_test(vec![(name.clone(), "MEMAB_BANK_ROWS:1:65".into())]);

        // The test has no prepared seed runner, so the observation can return
        // an unrelated seed error after it consumes the supplied script lines.
        let _ = bench.poll(&core);

        assert_eq!(
            bench.0.observed_script_bank_rows_for_test(&name),
            Some(65),
            "BenchRun::poll must pass the session's marker into the Q4 Run"
        );
        drop(bench);
        fs::remove_dir_all(base).unwrap();
    }
}

/// A startup milestone the benchmark record times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMark {
    /// The OS window exists.
    WindowCreated,
    /// Adapter, device, surface and the ImGui renderer are ready.
    GpuReady,
}

/// Record `mark` (first time only).
pub fn mark_startup(mark: StartupMark) {
    host_play::memory::mark_startup(match mark {
        StartupMark::WindowCreated => host_play::memory::StartupMark::WindowCreated,
        StartupMark::GpuReady => host_play::memory::StartupMark::GpuReady,
    });
}

/// The graphics adapter identity the run record names.
#[derive(Debug, Default)]
pub struct AdapterIdentity {
    name: String,
    backend: String,
    device_type: String,
    driver: String,
    driver_info: String,
    vendor: u32,
    device: u32,
    pci_bus_id: String,
}

impl AdapterIdentity {
    /// The adapter's name, backend and device type, as reported.
    pub fn new(name: String, backend: String, device_type: String) -> Self {
        Self {
            name,
            backend,
            device_type,
            ..Self::default()
        }
    }

    /// The driver name and driver details.
    pub fn with_driver(mut self, driver: String, driver_info: String) -> Self {
        self.driver = driver;
        self.driver_info = driver_info;
        self
    }

    /// The PCI vendor and device ids and bus id.
    pub fn with_pci(mut self, vendor: u32, device: u32, pci_bus_id: String) -> Self {
        self.vendor = vendor;
        self.device = device;
        self.pci_bus_id = pci_bus_id;
        self
    }
}

/// Record the adapter identity once for the run record (writes no log
/// line).
pub fn record_adapter(adapter: AdapterIdentity) {
    host_play::memory::record_adapter(host_play::memory::AdapterRecord {
        name: adapter.name,
        backend: adapter.backend,
        device_type: adapter.device_type,
        driver: adapter.driver,
        driver_info: adapter.driver_info,
        vendor: adapter.vendor,
        device: adapter.device,
        pci_bus_id: adapter.pci_bus_id,
    });
}

/// Times one panel UI frame for the run record while it lives. The host
/// timer stays in a process slot (no allocation per frame); the panel times
/// one frame at a time on its UI thread.
pub struct PanelFrameTimer {
    _started: (),
}

static PANEL_FRAME: Mutex<Option<host_play::memory::PanelFrameTimer>> = Mutex::new(None);

fn panel_frame() -> MutexGuard<'static, Option<host_play::memory::PanelFrameTimer>> {
    PANEL_FRAME.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PanelFrameTimer {
    /// Start timing a frame.
    pub fn start() -> Self {
        let timer = host_play::memory::PanelFrameTimer::start();
        *panel_frame() = Some(timer);
        Self { _started: () }
    }

    /// The frame's swapchain image was just presented (call right after
    /// `present()`).
    pub fn presented(&self) {
        if let Some(timer) = panel_frame().as_ref() {
            timer.presented();
        }
    }
}

impl Drop for PanelFrameTimer {
    fn drop(&mut self) {
        // Dropping the host timer records the frame time.
        let timer = panel_frame().take();
        drop(timer);
    }
}
