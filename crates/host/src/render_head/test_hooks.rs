//! Integration-test budget configuration, paint-freeze hook, and layout receipts.

use std::cell::Cell;
use std::sync::LazyLock;

use client_adapter::render::budget::{RenderBudget, RenderBudgetLimits};
use client_adapter::render::Renderer;

use crate::render::RenderError;
use crate::FrameBuf;

use super::head::Head;
use super::process::{configure_custom_budget, process_budget_receipt, ProcessRender};

/// Paint-only hook used by draw-memory tests to simulate `scene_state = 1`
/// loading splashes without mutating simulation state.
pub trait RenderTestControl: Send + Sync {
    fn loading_paint(&self) -> bool {
        false
    }
}

/// Supply fixture-owned memory ceilings before the process render budget or
/// first head is constructed.
pub fn configure_render_budgets(limits: RenderBudgetLimits) -> Result<(), RenderError> {
    configure_custom_budget(limits)
}

/// Charge headed shared-device initialization to the configured process budget.
pub fn with_process_render_budget<T>(action: impl FnOnce() -> T) -> T {
    super::with_process_render_budget(action)
}

/// Fixed render scalar storage grouped by the accepted memory rows.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct ScalarReceipt {
    s_head: usize,
    s_gate: usize,
    s_consumer_active_bytes: usize,
    s_consumer: usize,
    s_service: usize,
    mailbox_per_loaded_bot_bytes: usize,
    head_inline_bytes: usize,
    head_thread_local_bytes: usize,
    head_wake_arc_allocation_bytes: usize,
    head_cell_arc_allocation_bytes: usize,
    head_budget_state_allocation_count: usize,
    head_budget_arc_allocation_bytes: usize,
    render_process_static_bytes: usize,
    fair_process_static_bytes: usize,
    render_service_arc_allocation_bytes: usize,
    process_budget_state_allocation_count: usize,
    process_budget_arc_allocation_bytes: usize,
    present_gate_arc_allocation_bytes: usize,
    present_retained_arc_allocation_bytes: usize,
    present_registration_descriptor_bytes: usize,
    present_held_frame_descriptor_bytes: usize,
    present_draining_gate_arc_allocation_bytes: usize,
    present_process_service_bytes: usize,
}

impl ScalarReceipt {
    pub const fn s_head(self) -> usize {
        self.s_head
    }
    pub const fn s_gate(self) -> usize {
        self.s_gate
    }
    pub const fn s_consumer_active_bytes(self) -> usize {
        self.s_consumer_active_bytes
    }
    pub const fn s_consumer(self) -> usize {
        self.s_consumer
    }
    pub const fn s_service(self) -> usize {
        self.s_service
    }
    pub const fn mailbox_per_loaded_bot_bytes(self) -> usize {
        self.mailbox_per_loaded_bot_bytes
    }
    pub const fn head_inline_bytes(self) -> usize {
        self.head_inline_bytes
    }
    pub const fn head_thread_local_bytes(self) -> usize {
        self.head_thread_local_bytes
    }
    pub const fn head_wake_arc_allocation_bytes(self) -> usize {
        self.head_wake_arc_allocation_bytes
    }
    pub const fn head_cell_arc_allocation_bytes(self) -> usize {
        self.head_cell_arc_allocation_bytes
    }
    pub const fn head_budget_state_allocation_count(self) -> usize {
        self.head_budget_state_allocation_count
    }
    pub const fn head_budget_arc_allocation_bytes(self) -> usize {
        self.head_budget_arc_allocation_bytes
    }
    pub const fn render_process_static_bytes(self) -> usize {
        self.render_process_static_bytes
    }
    pub const fn fair_process_static_bytes(self) -> usize {
        self.fair_process_static_bytes
    }
    pub const fn render_service_arc_allocation_bytes(self) -> usize {
        self.render_service_arc_allocation_bytes
    }
    pub const fn process_budget_state_allocation_count(self) -> usize {
        self.process_budget_state_allocation_count
    }
    pub const fn process_budget_arc_allocation_bytes(self) -> usize {
        self.process_budget_arc_allocation_bytes
    }
    pub const fn present_gate_arc_allocation_bytes(self) -> usize {
        self.present_gate_arc_allocation_bytes
    }
    pub const fn present_retained_arc_allocation_bytes(self) -> usize {
        self.present_retained_arc_allocation_bytes
    }
    pub const fn present_registration_descriptor_bytes(self) -> usize {
        self.present_registration_descriptor_bytes
    }
    pub const fn present_held_frame_descriptor_bytes(self) -> usize {
        self.present_held_frame_descriptor_bytes
    }
    pub const fn present_draining_gate_arc_allocation_bytes(self) -> usize {
        self.present_draining_gate_arc_allocation_bytes
    }
    pub const fn present_process_service_bytes(self) -> usize {
        self.present_process_service_bytes
    }
}

fn head_budget_metrics(budgets_enabled: bool) -> (usize, usize, usize) {
    if !budgets_enabled {
        return (std::mem::size_of::<Cell<bool>>(), 0, 0);
    }
    (
        std::mem::size_of::<Cell<bool>>() + RenderBudget::thread_local_storage_bytes(),
        RenderBudget::head_local_state_count(),
        RenderBudget::head_local_state_allocation_bytes(),
    )
}

/// Return release `size_of` receipts for one head, one GPU gate, one
/// registered/draining consumer, and the process-wide render owners.
pub fn scalar_receipt() -> ScalarReceipt {
    let present = client_adapter::render::backend::present::test_hooks::scalar_receipt();
    let process_budget = process_budget_receipt();
    let budgets_enabled = process_budget.state_allocation_count != 0;
    let head_inline_bytes = std::mem::size_of::<Head>() - std::mem::size_of::<Renderer>();
    let (head_thread_local_bytes, head_budget_count, head_budget_bytes) =
        head_budget_metrics(budgets_enabled);
    let s_head = head_inline_bytes + head_thread_local_bytes + head_budget_bytes;
    let render_process_static_bytes = std::mem::size_of::<LazyLock<ProcessRender>>();
    let render_service_arc_allocation_bytes = crate::render::service_arc_allocation_bytes();
    let present_process_service_bytes = present.process_service_bytes();
    let s_service = render_process_static_bytes
        + render_service_arc_allocation_bytes
        + process_budget.state_allocation_bytes
        + present_process_service_bytes;
    let s_consumer = present.s_consumer();
    let present_draining_gate_arc_allocation_bytes = present.draining_gate_allocation_bytes();
    let s_consumer_active_bytes = s_consumer
        .checked_sub(present_draining_gate_arc_allocation_bytes)
        .expect("draining gate allocation is included in the consumer receipt");
    ScalarReceipt {
        s_head,
        s_gate: present.s_gate(),
        s_consumer_active_bytes,
        s_consumer,
        s_service,
        mailbox_per_loaded_bot_bytes: FrameBuf::fixed_storage_bytes(),
        head_inline_bytes,
        head_thread_local_bytes,
        head_wake_arc_allocation_bytes: 0,
        head_cell_arc_allocation_bytes: 0,
        head_budget_state_allocation_count: head_budget_count,
        head_budget_arc_allocation_bytes: head_budget_bytes,
        render_process_static_bytes,
        fair_process_static_bytes: 0,
        render_service_arc_allocation_bytes,
        process_budget_state_allocation_count: process_budget.state_allocation_count,
        process_budget_arc_allocation_bytes: process_budget.state_allocation_bytes,
        present_gate_arc_allocation_bytes: present.gate_allocation_bytes(),
        present_retained_arc_allocation_bytes: present.retained_present_allocation_bytes(),
        present_registration_descriptor_bytes: present.registration_descriptor_bytes(),
        present_held_frame_descriptor_bytes: present.held_frame_descriptor_bytes(),
        present_draining_gate_arc_allocation_bytes,
        present_process_service_bytes,
    }
}
