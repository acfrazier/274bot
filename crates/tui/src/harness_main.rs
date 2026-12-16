//! `tui-harness` entry point: the operator lifecycle plus the `--live` and
//! `--live-file` proof runs behind `live-harness`.

#[cfg(feature = "memory-profile")]
#[global_allocator]
static ALLOCATOR: frontend_core::process::BenchmarkAllocator =
    frontend_core::process::BENCHMARK_ALLOCATOR;

use std::process::ExitCode;

fn main() -> ExitCode {
    let _drain = api::hostlog::stderr_drain();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) =
        frontend_core::prefs::maintenance_command(frontend_core::prefs::StateFrontend::Tui, &argv)
    {
        return ExitCode::from(code as u8);
    }
    tui::bin::run_process(tui::bin::harness_main)
}
