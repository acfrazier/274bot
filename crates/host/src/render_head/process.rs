//! Process render-head registry, host overlay hook, and shared render budget.

use std::cell::Cell;
use std::sync::LazyLock;
#[cfg(feature = "render-test-hooks")]
use std::sync::Mutex;

use client_adapter::render::budget::{RenderBudget, RenderBudgetLimits, RenderBudgetScope};

use crate::render::RenderService;

thread_local! {
    static HOST_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub(in crate::render_head) struct HostPaintScope {
    previous: bool,
}

impl HostPaintScope {
    pub(in crate::render_head) fn enter() -> Self {
        Self {
            previous: HOST_ACTIVE.replace(true),
        }
    }
}

impl Drop for HostPaintScope {
    fn drop(&mut self) {
        HOST_ACTIVE.set(self.previous);
    }
}

pub(in crate::render_head) fn host_active() -> bool {
    HOST_ACTIVE.get()
}

#[cfg(feature = "render-test-hooks")]
struct CustomBudgetConfig {
    started: bool,
    budget: Option<RenderBudget>,
}

#[cfg(feature = "render-test-hooks")]
static CUSTOM_BUDGET: Mutex<CustomBudgetConfig> = Mutex::new(CustomBudgetConfig {
    started: false,
    budget: None,
});

#[cfg(feature = "render-test-hooks")]
pub(in crate::render_head) fn configure_custom_budget(
    limits: RenderBudgetLimits,
) -> Result<(), crate::render::RenderError> {
    let mut cfg = CUSTOM_BUDGET
        .lock()
        .expect("custom render budget lock is never poisoned");
    if cfg.started || cfg.budget.is_some() {
        return Err(crate::render::RenderError::ConfigurationLocked);
    }
    cfg.budget = Some(RenderBudget::new(limits));
    Ok(())
}

pub(in crate::render_head) struct ProcessRender {
    pub(in crate::render_head) service: RenderService,
    pub(in crate::render_head) budget: RenderBudget,
}

fn build_process_render() -> ProcessRender {
    client_adapter::render::backend::cpu::set_cpu_host_overlay_hook(host_active);
    #[cfg(feature = "render-test-hooks")]
    let budget = {
        let mut cfg = CUSTOM_BUDGET
            .lock()
            .expect("custom render budget lock is never poisoned");
        cfg.started = true;
        cfg.budget
            .take()
            .unwrap_or_else(|| RenderBudget::new(RenderBudgetLimits::default()))
    };
    #[cfg(not(feature = "render-test-hooks"))]
    let budget = RenderBudget::new(RenderBudgetLimits::default());
    ProcessRender {
        service: RenderService::new(),
        budget,
    }
}

pub(in crate::render_head) static PROCESS: LazyLock<ProcessRender> =
    LazyLock::new(build_process_render);

pub(in crate::render_head) fn head_budget() -> RenderBudget {
    RenderBudget::for_head(&PROCESS.budget)
}

/// Run shared-client work (such as GPU device injection) under the process
/// render budget so the shared `GpuContext` matches head budget scopes.
pub fn with_process_render_budget<T>(action: impl FnOnce() -> T) -> T {
    let _scope = RenderBudget::scope(&PROCESS.budget);
    action()
}

pub(crate) fn slot_budget_scope(head: Option<&super::head::Head>) -> Option<RenderBudgetScope> {
    LazyLock::force(&PROCESS);
    Some(head.map_or_else(
        || RenderBudget::scope(&PROCESS.budget),
        super::head::Head::budget_scope,
    ))
}

#[cfg(feature = "render-test-hooks")]
pub(in crate::render_head) fn process_budget_receipt(
) -> client_adapter::render::budget::RenderBudgetScalarReceipt {
    let cfg = CUSTOM_BUDGET
        .lock()
        .expect("custom render budget lock is never poisoned");
    if let Some(budget) = cfg.budget.as_ref() {
        return budget.scalar_allocation_receipt(None);
    }
    drop(cfg);
    if let Some(process) = LazyLock::get(&PROCESS) {
        return process.budget.scalar_allocation_receipt(None);
    }
    RenderBudget::new(RenderBudgetLimits::default()).scalar_allocation_receipt(None)
}
