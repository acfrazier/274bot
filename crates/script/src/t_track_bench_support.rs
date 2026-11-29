use serde_json::{json, Value};
use std::hint::black_box;
use std::io::Write;
use std::time::Instant;

pub const SAMPLES: usize = 1_000;
pub const WARMUP: usize = 32;
pub const CALLS: usize = WARMUP + 1 + SAMPLES;
const PROCESS_WARMUP_MS: u64 = 250;

pub fn warm_process() {
    let started = Instant::now();
    let mut value = 1_u64;
    while started.elapsed() < std::time::Duration::from_millis(PROCESS_WARMUP_MS) {
        value = value
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        black_box(value);
    }
}

pub fn batch_size(class: &str) -> usize {
    match class {
        "admission/grant-release"
        | "admission/jobs-saturated"
        | "admission/bytes-saturated"
        | "admission/handles-saturated" => 1_024,
        "seat/foreground-filter-release" => 16,
        "seat/owned-batch"
        | "seat/admit-revoke-taken-batch"
        | "slot/mixed-dispatch"
        | "work-service/admit-complete-release" => 8,
        "work-service/saturated-refusal" => 256,
        "work-service/contended-capacity" => 1,
        _ => panic!("unknown benchmark class: {class}"),
    }
}

pub fn measure(class: &str, zero_allocations: bool, mut operation: impl FnMut()) -> Value {
    let operations_per_sample = batch_size(class);
    let mut batch = || {
        for _ in 0..operations_per_sample {
            operation();
        }
    };
    for _ in 0..WARMUP {
        batch();
    }
    let allocations = allocation_counter::measure(&mut batch);
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        batch();
        samples.push(black_box(started.elapsed().as_nanos() as u64));
    }
    assert_eq!(samples.len() + WARMUP + 1, CALLS);
    if zero_allocations {
        assert_eq!(
            allocations.count_total, 0,
            "{class} allocated after activation"
        );
    }
    json!({
        "class": class,
        "samples_ns": samples,
        "operations_per_sample": operations_per_sample,
        "allocations_per_sample": allocations.count_total,
        "bytes_per_sample": allocations.bytes_total,
        "zero_allocations_required": zero_allocations,
    })
}

pub fn write_report(classes: Vec<Value>) {
    let path = std::env::var_os("T_TRACK_OUT").expect("T_TRACK_OUT names the benchmark report");
    assert!(
        std::path::Path::new(&path).is_absolute(),
        "T_TRACK_OUT must be absolute"
    );
    let report = json!({
        "schema": 2,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "release": !cfg!(debug_assertions),
        "samples": SAMPLES,
        "warmup": WARMUP,
        "process_warmup_ms": PROCESS_WARMUP_MS,
        "seeded_slow_class": std::env::var("T_TRACK_SEED_SLOW_CLASS").ok(),
        "classes": classes,
    });
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    file.write_all(&serde_json::to_vec_pretty(&report).unwrap())
        .unwrap();
}
