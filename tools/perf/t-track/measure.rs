use serde_json::{json, Value};
use std::hint::black_box;
use std::io::Write;
use std::time::Instant;

pub const SAMPLES: usize = 1_000;
pub const WARMUP: usize = 32;
pub const CALLS: usize = WARMUP + 1 + SAMPLES;

pub fn measure(class: &str, zero_allocations: bool, mut operation: impl FnMut()) -> Value {
    for _ in 0..WARMUP {
        operation();
    }
    let allocations = allocation_counter::measure(&mut operation);
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        operation();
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
        "allocations_per_operation": allocations.count_total,
        "bytes_per_operation": allocations.bytes_total,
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
        "schema": 1,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "release": !cfg!(debug_assertions),
        "samples": SAMPLES,
        "warmup": WARMUP,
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
