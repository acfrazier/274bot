use super::GpuFaultState;

#[test]
fn destroyed_device_lost_is_ignored() {
    let faults = GpuFaultState::default();
    faults.record_device_lost(wgpu::DeviceLostReason::Destroyed, "shutdown".to_owned());
    assert!(faults.take_device_lost().is_none());
}

#[test]
fn unexpected_device_lost_latches_and_drains_message() {
    let faults = GpuFaultState::default();
    faults.record_device_lost(
        wgpu::DeviceLostReason::Unknown,
        "DXGI_ERROR_DEVICE_REMOVED".to_owned(),
    );
    let first = faults.take_device_lost().expect("device lost should latch");
    assert!(first.contains("DXGI_ERROR_DEVICE_REMOVED"), "{first}");
    let second = faults
        .take_device_lost()
        .expect("device lost remains latched once set");
    assert_eq!(second, "device lost");
}

#[test]
fn uncaptured_error_records_first_and_drains() {
    let faults = GpuFaultState::default();
    faults.record_uncaptured(wgpu::Error::Internal {
        source: Box::new(std::io::Error::other("surface lost")),
        description: "surface lost".to_owned(),
    });
    faults.record_uncaptured(wgpu::Error::Internal {
        source: Box::new(std::io::Error::other("second")),
        description: "second".to_owned(),
    });
    let captured = faults
        .take_uncaptured()
        .expect("uncaptured error should be recorded");
    assert!(captured.contains("surface lost"), "{captured}");
    assert!(faults.take_uncaptured().is_none());
}
