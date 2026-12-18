//! Process start and stop for the front-end binaries, and process-wide
//! facts the front ends read.

/// Whether host debug diagnostics are on (`BOT_DEBUG`).
pub fn debug_enabled() -> bool {
    host::debug_enabled()
}

/// Why the process could not start.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StartError(String);

/// Start process-owned host logging and initialize the enabled script runtime
/// before any script or slot work.
/// With JS, start the protected V8 platform on the process main thread.
/// With the memory benchmark, also mark the process start.
pub fn bootstrap() -> Result<(), StartError> {
    api::hostlog::start_stderr_writer();
    #[cfg(feature = "js")]
    {
        script_js::install_cards().map_err(|error| StartError(error.to_string()))?;
        script_js::bootstrap_v8_platform().map_err(|error| StartError(error.to_string()))?;
    }
    #[cfg(feature = "memory-profile")]
    host::memory::mark_process_start();
    Ok(())
}

/// Raise the open-file soft limit before any slot starts (a Finder-launched
/// macOS app gets 256). The session log records the result when it opens.
pub fn raise_fd_limit() {
    let _ = host::fd_limit::raise_at_startup();
}

/// Why background work did not stop in order.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ShutdownError(String);

/// Stop the shared background workers, if any started, waiting up to their
/// fixed deadline.
pub fn shutdown_background_work() -> Result<(), ShutdownError> {
    script::work_admission::WorkService::shutdown_if_started()
        .map_err(|error| ShutdownError(error.to_string()))
}

/// Shut down shared background workers, log any shutdown error, and exit the
/// process cleanly through the host-log exit path.
pub fn exit_after_work_shutdown(code: i32) -> ! {
    let code = match shutdown_background_work() {
        Ok(()) => code,
        Err(error) => {
            api::host_log!(
                stderr;
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Error,
                "background work shutdown: {error}"
            );
            1
        }
    };
    api::hostlog::exit_process(code)
}

/// The memory benchmark's global allocator for the front-end binaries:
/// counts requested Rust bytes (or forwards to the system allocator under
/// `memory-profile-no-alloc`). Install with `#[global_allocator]`.
#[cfg(feature = "memory-profile")]
pub struct BenchmarkAllocator;

/// The value to install as the benchmark's global allocator.
#[cfg(feature = "memory-profile")]
pub const BENCHMARK_ALLOCATOR: BenchmarkAllocator = BenchmarkAllocator;

// SAFETY: every method forwards its arguments unchanged to host-play's
// benchmark allocator, which upholds the `GlobalAlloc` contract; this type
// adds no state and no work, so the contract (layout validity, pointer
// provenance, dealloc with the allocating layout) holds exactly as for the
// forwarded allocator.
#[cfg(feature = "memory-profile")]
unsafe impl std::alloc::GlobalAlloc for BenchmarkAllocator {
    #[inline]
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: the caller's `alloc` contract is passed through unchanged.
        unsafe { host::memory::BENCHMARK_ALLOCATOR.alloc(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: `ptr` came from this allocator, which is the forwarded one,
        // with this `layout`.
        unsafe { host::memory::BENCHMARK_ALLOCATOR.dealloc(ptr, layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        // SAFETY: the caller's `alloc_zeroed` contract is passed through.
        unsafe { host::memory::BENCHMARK_ALLOCATOR.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr`/`layout` came from the forwarded allocator and the
        // caller's `realloc` contract is passed through unchanged.
        unsafe { host::memory::BENCHMARK_ALLOCATOR.realloc(ptr, layout, new_size) }
    }
}
