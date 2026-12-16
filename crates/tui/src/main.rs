//! `tui-play` entry point: parse the operator flags and run the interactive
//! headless panel, the vector demo or map packaging. The proof runs live in
//! `tui-harness` (`harness_main.rs`).

#[cfg(feature = "memory-profile")]
#[global_allocator]
static ALLOCATOR: frontend_core::process::BenchmarkAllocator =
    frontend_core::process::BENCHMARK_ALLOCATOR;

use std::process::ExitCode;

fn main() -> ExitCode {
    tui::bin::run_process(tui::bin::main)
}
