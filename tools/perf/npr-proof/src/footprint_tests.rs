use super::*;

#[test]
fn revision_one_abi_and_native_measurement_are_supported() {
    assert_eq!(size_of::<TaskVmInfoRev1>(), 152);
    assert!(bytes().expect("native TASK_VM_INFO") > 0);
}

#[test]
fn sampler_joins_with_a_real_peak_and_no_sample_vector() {
    let mut sampler = Sampler::start().expect("native sampler");
    sampler.begin().expect("begin");
    let result = sampler.finish().expect("joined sampler");
    assert!(result.sample_count >= 1);
    assert!(result.peak_bytes > 0);
    assert_eq!(result.nominal_interval_ns, 1_000_000);
}

#[test]
fn dropping_before_begin_releases_the_waiting_thread() {
    drop(Sampler::start().expect("native sampler"));
}
