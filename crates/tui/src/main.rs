//! `tui-play` entry point: parse flags and run the interactive headless
//! panel or a `--live script_<name>` harness (PASS/FAIL from the scenario
//! runner, not a screenshot).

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
    if let Err(error) = frontend_core::process::bootstrap() {
        api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "{error}");
        return ExitCode::FAILURE;
    }
    frontend_core::process::raise_fd_limit();
    frontend_core::frame_watch::arm("tui");
    let result = tui::bin::main();
    if let Err(error) = frontend_core::process::shutdown_background_work() {
        api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "background work shutdown: {error}");
        ExitCode::FAILURE
    } else {
        result
    }
}
