//! `panel-harness` entry point: the operator lifecycle plus the live, smoke,
//! qualify and offline fixture proof runs behind `live-harness`.

#[cfg(feature = "memory-profile")]
#[global_allocator]
static ALLOCATOR: frontend_core::process::BenchmarkAllocator =
    frontend_core::process::BENCHMARK_ALLOCATOR;

fn main() -> std::process::ExitCode {
    let _drain = api::hostlog::stderr_drain();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) =
        frontend_core::prefs::maintenance_command(frontend_core::prefs::StateFrontend::Panel, &argv)
    {
        return std::process::ExitCode::from(code as u8);
    }
    if let Err(error) = frontend_core::process::bootstrap() {
        api::host_log!(
            stderr;
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "panel: {error}"
        );
        return std::process::ExitCode::FAILURE;
    }
    let args = match panel::parse_args(argv, std::env::var("BOT_LIVE").ok().as_deref()) {
        Ok(args) => args,
        Err((code, msg)) => {
            eprintln!("{msg}");
            api::hostlog::exit_process(code);
        }
    };
    frontend_core::process::raise_fd_limit();
    frontend_core::frame_watch::arm("panel");
    frontend_core::launch::warn_legacy_passphrase_env("panel-harness");
    let run = panel::run_panel(args);
    let shutdown = frontend_core::process::shutdown_background_work();
    if let Err(error) = &run {
        api::host_log!(
            stderr;
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "panel: {error}"
        );
    }
    if let Err(error) = &shutdown {
        api::host_log!(
            stderr;
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "background work shutdown: {error}"
        );
    }
    if run.is_err() || shutdown.is_err() {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}
