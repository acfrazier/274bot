#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
use super::budget::RetainedPresentCounters;
#[cfg(feature = "render-diagnostics")]
use super::diagnostics;
use super::{
    ConsumerFrame, ConsumerRegistration, PresentGate, RetainedPresent, RetainedPresentBudget,
};
use std::sync::atomic::AtomicUsize;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScalarReceipt {
    gate_allocation_bytes: usize,
    retained_present_allocation_bytes: usize,
    registration_descriptor_bytes: usize,
    held_frame_descriptor_bytes: usize,
    process_service_bytes: usize,
}

impl ScalarReceipt {
    pub const fn gate_allocation_bytes(self) -> usize {
        self.gate_allocation_bytes
    }

    pub const fn retained_present_allocation_bytes(self) -> usize {
        self.retained_present_allocation_bytes
    }

    pub const fn registration_descriptor_bytes(self) -> usize {
        self.registration_descriptor_bytes
    }

    pub const fn held_frame_descriptor_bytes(self) -> usize {
        self.held_frame_descriptor_bytes
    }

    /// A draining retained resource keeps its producer's Arc allocation
    /// through its Weak handle, even after the gate payload is dropped.
    pub const fn draining_gate_allocation_bytes(self) -> usize {
        self.gate_allocation_bytes
    }

    pub const fn process_service_bytes(self) -> usize {
        self.process_service_bytes
    }

    pub const fn s_gate(self) -> usize {
        self.gate_allocation_bytes
    }

    /// Maximum fixed descriptors for one active-or-draining consumer.
    /// The gate term covers retirement while new heads are attached;
    /// an actual owner census must not count an active gate twice.
    pub const fn s_consumer(self) -> usize {
        self.retained_present_allocation_bytes
            + self.registration_descriptor_bytes
            + self.held_frame_descriptor_bytes
            + self.draining_gate_allocation_bytes()
    }
}

fn arc_allocation_bytes<T>() -> usize {
    std::alloc::Layout::new::<(AtomicUsize, AtomicUsize)>()
        .extend(std::alloc::Layout::new::<T>())
        .expect("fixed retained-present Arc layout fits usize")
        .0
        .pad_to_align()
        .size()
}

pub fn scalar_receipt() -> ScalarReceipt {
    #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
    let diagnostic_bytes = std::mem::size_of::<LazyLock<RetainedPresentCounters>>()
        + super::super::readback::diagnostic_storage_bytes()
        + {
            #[cfg(feature = "render-diagnostics")]
            {
                diagnostics::static_storage_bytes()
            }
            #[cfg(not(feature = "render-diagnostics"))]
            {
                0
            }
        };
    #[cfg(not(any(feature = "render-diagnostics", feature = "draw-memory-profile")))]
    let diagnostic_bytes = 0;
    ScalarReceipt {
        gate_allocation_bytes: arc_allocation_bytes::<PresentGate>(),
        retained_present_allocation_bytes: arc_allocation_bytes::<RetainedPresent>(),
        registration_descriptor_bytes: std::mem::size_of::<ConsumerRegistration>(),
        held_frame_descriptor_bytes: std::mem::size_of::<ConsumerFrame>(),
        process_service_bytes: std::mem::size_of::<LazyLock<RetainedPresentBudget>>()
            + 2 * std::mem::size_of::<AtomicUsize>()
            + diagnostic_bytes,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(feature = "render-diagnostics"))]
    use super::super::{RetainedPresentPermit, RetainedState};
    use super::*;
    #[cfg(not(feature = "render-diagnostics"))]
    use crate::render::backend::capture::CaptureGeometry;
    #[cfg(not(feature = "render-diagnostics"))]
    use std::sync::atomic::AtomicBool;
    #[cfg(not(feature = "render-diagnostics"))]
    use std::sync::{Mutex, Weak};

    #[test]
    #[cfg(not(feature = "render-diagnostics"))]
    fn production_retained_owner_keeps_the_frozen_layout() {
        // The complete owner field types before lifetime observation, in
        // declaration order; a tuple gets the same field layout as a
        // struct of these fields.
        type ProductionOwner = (
            wgpu::Device,
            wgpu::Queue,
            CaptureGeometry,
            wgpu::Texture,
            wgpu::TextureView,
            Mutex<RetainedState>,
            AtomicBool,
            crate::profiling::Allocation,
            RetainedPresentPermit,
            Weak<PresentGate>,
        );
        assert_eq!(
            std::mem::size_of::<RetainedPresent>(),
            std::mem::size_of::<ProductionOwner>(),
        );
        assert_eq!(
            std::mem::align_of::<RetainedPresent>(),
            std::mem::align_of::<ProductionOwner>(),
        );
    }

    #[test]
    fn retained_present_scalar_size_tripwires() {
        let receipt = scalar_receipt();
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(receipt.registration_descriptor_bytes(), 24);
            assert_eq!(receipt.held_frame_descriptor_bytes(), 32);
        }
        assert!(receipt.gate_allocation_bytes() > std::mem::size_of::<PresentGate>());
        assert!(
            receipt.retained_present_allocation_bytes() > std::mem::size_of::<RetainedPresent>()
        );
        println!("retained-present scalar receipt: {receipt:?}");
    }
}
