//! Service and consumer getters for [`ScalarReceipt`](super::ScalarReceipt).
use super::ScalarReceipt;

impl ScalarReceipt {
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
