//! Pre-init calibration overrides and the process render budget they produce.

#[cfg(feature = "render-test-hooks")]
use std::cell::Cell;
#[cfg(feature = "render-test-hooks")]
use std::cell::RefCell;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::Mutex;
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

#[cfg(feature = "render-test-hooks")]
use super::super::head::GpuFrame;
use super::super::process::{RENDER_GRANT_TTL, RENDER_SCENE_QUANTUM};
use super::*;

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub(super) struct Configuration {
    pub(super) started: bool,
    #[cfg(feature = "render-test-hooks")]
    pub(super) fixture: Option<test_hooks::ProcessFixture>,
    pub(super) budget: Option<client::render::budget::RenderBudget>,
    #[cfg(feature = "render-test-hooks")]
    pub(super) control: Option<Arc<dyn test_hooks::RenderTestControl>>,
}
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub(super) static CONFIG: Mutex<Configuration> = Mutex::new(Configuration {
    started: false,
    #[cfg(feature = "render-test-hooks")]
    fixture: None,
    budget: None,
    #[cfg(feature = "render-test-hooks")]
    control: None,
});
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub(super) static CALIBRATION: OnceLock<CalibrationConfig> = OnceLock::new();
pub(super) static INITIALIZED: LazyLock<CalibrationConfig> = LazyLock::new(|| {
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    let (calibration, budget) = {
        let mut config = lock(&CONFIG);
        config.started = true;
        (
            CALIBRATION.get().copied().unwrap_or_default(),
            config.budget.take(),
        )
    };
    #[cfg(not(any(feature = "render-diagnostics", feature = "render-test-hooks")))]
    let (calibration, budget) = (CalibrationConfig::default(), None);
    let budget = budget.unwrap_or_else(|| {
        client::render::budget::RenderBudget::new(
            client::render::budget::RenderBudgetLimits::default(),
        )
    });
    assert!(BUDGET.set(budget).is_ok());
    calibration
});
pub(super) static BUDGET: OnceLock<client::render::budget::RenderBudget> = OnceLock::new();

/// Pre-init overrides for diagnostic and test runs of the production renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalibrationConfig {
    /// Maximum lifetime of an unconsumed GPU scene grant.
    pub grant_ttl: Duration,
    /// Maximum time a consumed scene lease may occupy the render workspace.
    pub scene_quantum: Duration,
}

impl Default for CalibrationConfig {
    fn default() -> Self {
        Self {
            grant_ttl: RENDER_GRANT_TTL,
            scene_quantum: RENDER_SCENE_QUANTUM,
        }
    }
}

/// Override production timing once, before the process service or any head exists.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub fn configure_calibration(config: CalibrationConfig) -> Result<(), RenderError> {
    let process = lock(&CONFIG);
    if process.started || CALIBRATION.get().is_some() {
        return Err(RenderError::ConfigurationLocked);
    }
    validate_calibration(config)?;
    CALIBRATION
        .set(config)
        .map_err(|_| RenderError::ConfigurationLocked)
}

/// Whether a diagnostic or test harness supplied explicit pre-init timings.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub fn calibration_configured() -> bool {
    CALIBRATION.get().is_some()
}

/// Configure explicit calibration memory bounds before the process service or
/// any render head is created. The limits use the same real render budget
/// source for diagnostics and test-hook builds.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub fn configure_calibration_limits(
    limits: client::render::budget::RenderBudgetLimits,
) -> Result<(), RenderError> {
    let mut process = lock(&CONFIG);
    if process.started || process.budget.is_some() {
        return Err(RenderError::ConfigurationLocked);
    }
    process.budget = Some(client::render::budget::RenderBudget::new(limits));
    Ok(())
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub(super) fn validate_calibration(config: CalibrationConfig) -> Result<(), RenderError> {
    let service = RenderService::new(config.grant_ttl)?;
    service.set_consumed_quantum(config.scene_quantum)
}

#[cfg(feature = "render-test-hooks")]
pub(super) fn configured_test_control() -> Option<Arc<dyn test_hooks::RenderTestControl>> {
    lock(&CONFIG).control.clone()
}

#[cfg(feature = "render-test-hooks")]
pub(super) fn process_budget_scalar_receipt() -> client::render::budget::RenderBudgetScalarReceipt {
    let config = lock(&CONFIG);
    if let Some(budget) = config.budget.as_ref() {
        return budget.scalar_allocation_receipt(None);
    }
    if let Some(budget) = BUDGET.get() {
        return budget.scalar_allocation_receipt(None);
    }
    client::render::budget::RenderBudgetScalarReceipt::default()
}

#[cfg(feature = "render-test-hooks")]
pub(super) fn fair_process_static_bytes() -> usize {
    std::mem::size_of::<Mutex<Configuration>>()
        + std::mem::size_of::<OnceLock<CalibrationConfig>>()
        + std::mem::size_of::<LazyLock<CalibrationConfig>>()
        + std::mem::size_of::<OnceLock<client::render::budget::RenderBudget>>()
        + {
            #[cfg(feature = "render-diagnostics")]
            {
                client::render::budget::diagnostic_static_storage_bytes()
            }
            #[cfg(not(feature = "render-diagnostics"))]
            {
                0
            }
        }
}

#[cfg(feature = "render-test-hooks")]
pub(super) fn head_thread_local_bytes(budgets_enabled: bool) -> usize {
    std::mem::size_of::<RefCell<Option<GpuFrame>>>()
        + 2 * std::mem::size_of::<Cell<bool>>()
        + std::mem::size_of::<Cell<Option<ReservationIdentity>>>()
        + std::mem::size_of::<RefCell<Option<(HeadIdentity, Arc<dyn test_hooks::RenderTestControl>)>>>(
        )
        + if budgets_enabled {
            client::render::budget::RenderBudget::thread_local_storage_bytes()
        } else {
            0
        }
}

pub(super) fn initialize() -> CalibrationConfig {
    *INITIALIZED
}

pub(super) fn head_budget() -> Option<client::render::budget::RenderBudget> {
    BUDGET
        .get()
        .map(client::render::budget::RenderBudget::for_head)
}

pub(super) fn process_budget_scope() -> Option<client::render::budget::RenderBudgetScope> {
    BUDGET
        .get()
        .map(client::render::budget::RenderBudget::scope)
}

/// Run real shared-client work under the configured process budget.
///
/// The process service is initialized first so its configured budget is
/// installed before the caller begins the bounded operation.
pub fn with_process_render_budget<T>(action: impl FnOnce() -> T) -> T {
    LazyLock::force(&PROCESS);
    let _scope = process_budget_scope();
    action()
}

pub(super) fn heartbeat(now: Instant, deadline: Option<Deadline>) -> Option<Deadline> {
    let config = &*INITIALIZED;
    let beat = Deadline::at(
        now.checked_add(config.scene_quantum)
            .expect("validated calibration quantum"),
    );
    Some(deadline.map_or(beat, |due| {
        if due.instant() < beat.instant() {
            due
        } else {
            beat
        }
    }))
}
