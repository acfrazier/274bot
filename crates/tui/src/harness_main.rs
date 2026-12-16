//! `tui-harness` entry point: the operator lifecycle plus the `--live` and
//! `--live-file` proof runs behind `live-harness`.

#[cfg(feature = "memory-profile")]
#[global_allocator]
static ALLOCATOR: frontend_core::process::BenchmarkAllocator =
    frontend_core::process::BENCHMARK_ALLOCATOR;

use std::process::ExitCode;

fn main() -> ExitCode {
    tui::bin::run_process(tui::bin::harness_main)
}
