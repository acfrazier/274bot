//! Process RSS / CPU sample for live harnesses and the panel resource card.
//!
//! [`sample_process`] first field is lifetime peak resident:
//! - macos/linux: `ru_maxrss` (bytes / KiB→bytes)
//! - windows: `PeakWorkingSetSize` from `GetProcessMemoryInfo`
//!
//! CPU second field is cumulative process user+kernel seconds (panel delta).
//! Failure sentinel remains `(0, 0.0)` for public tuple compatibility.

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn rss_bytes_from_ru_maxrss(raw: i64) -> u64 {
    if raw < 0 {
        return 0;
    }
    let n = raw as u64;
    #[cfg(target_os = "linux")]
    {
        n.saturating_mul(1024)
    }
    #[cfg(target_os = "macos")]
    {
        n
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = n;
        0
    }
}

/// Convert GetProcessTimes user/kernel `FILETIME` parts to seconds.
/// Those values are **CPU durations** in 100 ns units (not wall time since 1601).
/// Pure; factored for unit tests without calling the OS.
#[cfg(windows)]
pub(crate) fn filetime_parts_to_seconds(high: u32, low: u32) -> f64 {
    let ticks = ((high as u64) << 32) | (low as u64);
    ticks as f64 / 10_000_000.0
}

/// Combine Windows peak-resident and CPU samples into the public tuple.
/// If **either** sampler fails (`None`), return the joint failure sentinel
/// `(0, 0.0)` so panel treats the whole sample as Error (not mixed zeros).
/// Pure and OS-agnostic so Mac/Linux can unit-test mixed failure without
/// synthetic Win32 API failures. Wired only into the Windows `sample_process`.
#[cfg(windows)]
pub(crate) fn combine_windows_sample(peak: Option<u64>, cpu: Option<f64>) -> (u64, f64) {
    match (peak, cpu) {
        (Some(p), Some(c)) => (p, c),
        _ => (0, 0.0),
    }
}

/// Map a resident size to `Option`, never `Some(0)`.
#[cfg(windows)]
fn nonzero_resident(n: usize) -> Option<u64> {
    let n = n as u64;
    if n == 0 {
        None
    } else {
        Some(n)
    }
}

/// Raw `(WorkingSetSize, PeakWorkingSetSize)` when `GetProcessMemoryInfo` succeeds.
/// Callers map zeros to `None` / sentinel — do not treat a successful zero as real.
#[cfg(windows)]
fn windows_memory_counters() -> Option<(usize, usize)> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // GetCurrentProcess returns a pseudo-handle; do not CloseHandle it.
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb);
        if ok == 0 {
            return None;
        }
        Some((pmc.WorkingSetSize, pmc.PeakWorkingSetSize))
    }
}

#[cfg(windows)]
fn windows_cpu_seconds_total() -> Option<f64> {
    process_cpu_user_kernel().map(|(user, kernel)| user + kernel)
}

/// Process CPU time in seconds: `(user, kernel)`.
///
/// `None` when this OS has no sampler or the sampler fails. Callers that need
/// one total use `user + kernel` only where that sum is already the published
/// value. [`sample_process`] on macOS and Linux keeps its previous four-term
/// sum, because adding this pair is not bit-identical.
///
/// The memory-profile caller is feature-gated. On Windows, [`sample_process`]
/// uses this function too, so it stays available there without that feature.
#[cfg(any(feature = "memory-profile", windows))]
pub(crate) fn process_cpu_user_kernel() -> Option<(f64, f64)> {
    #[cfg(unix)]
    {
        self_rusage().map(|usage| unix_cpu_user_kernel(&usage))
    }
    #[cfg(windows)]
    {
        windows_cpu_user_kernel()
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

#[cfg(unix)]
fn self_rusage() -> Option<libc::rusage> {
    // SAFETY: `rusage` is a plain C struct. Zero is a valid initial value.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a writable `rusage` for this call. `RUSAGE_SELF` names this process.
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        None
    } else {
        Some(usage)
    }
}

#[cfg(all(unix, feature = "memory-profile"))]
fn timeval_seconds(value: libc::timeval) -> f64 {
    value.tv_sec as f64 + value.tv_usec as f64 / 1_000_000.0
}

#[cfg(all(unix, feature = "memory-profile"))]
fn unix_cpu_user_kernel(usage: &libc::rusage) -> (f64, f64) {
    (
        timeval_seconds(usage.ru_utime),
        timeval_seconds(usage.ru_stime),
    )
}

/// The previous [`sample_process`] CPU sum. Do not replace it with `user + kernel`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn unix_sample_cpu_seconds(usage: &libc::rusage) -> f64 {
    usage.ru_utime.tv_sec as f64
        + usage.ru_utime.tv_usec as f64 / 1e6
        + usage.ru_stime.tv_sec as f64
        + usage.ru_stime.tv_usec as f64 / 1e6
}

#[cfg(windows)]
pub(crate) fn windows_cpu_user_kernel() -> Option<(f64, f64)> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    // GetCurrentProcess pseudo-handle — do not close.
    unsafe {
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        );
        if ok == 0 {
            return None;
        }
        let user_s = filetime_parts_to_seconds(user.dwHighDateTime, user.dwLowDateTime);
        let kernel_s = filetime_parts_to_seconds(kernel.dwHighDateTime, kernel.dwLowDateTime);
        Some((user_s, kernel_s))
    }
}

pub fn sample_process() -> (u64, f64) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let Some(usage) = self_rusage() else {
            return (0, 0.0);
        };
        let rss = rss_bytes_from_ru_maxrss(usage.ru_maxrss);
        (rss, unix_sample_cpu_seconds(&usage))
    }
    #[cfg(windows)]
    {
        // First field = PeakWorkingSetSize (lifetime peak WS).
        // Either sampler fail → full (0, 0.0) sentinel (panel joint check).
        let peak = windows_memory_counters().and_then(|(_, peak)| nonzero_resident(peak));
        let cpu = windows_cpu_seconds_total();
        combine_windows_sample(peak, cpu)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        (0, 0.0)
    }
}

#[cfg(target_os = "macos")]
const TASK_VM_INFO_REV1_COUNT: libc::mach_msg_type_number_t = 38;

#[cfg(target_os = "macos")]
const TASK_VM_INFO_REV3_COUNT: libc::mach_msg_type_number_t = 84;

#[cfg(target_os = "macos")]
fn macos_task_vm_footprint(
    status: libc::kern_return_t,
    count: libc::mach_msg_type_number_t,
    info: &[u64; 42],
) -> (Option<u64>, Option<u64>) {
    if status != libc::KERN_SUCCESS || count < TASK_VM_INFO_REV1_COUNT {
        return (None, None);
    }
    let current = (info[18] > 0).then_some(info[18]);
    let peak = if count >= 44 {
        let peak = info[21] as i64;
        (peak > 0).then_some(peak as u64)
    } else {
        None
    };
    (current, peak)
}

/// Current footprint and lifetime footprint peak from one macOS task-info read.
/// A kernel that returns only REV1 or REV2 supplies no footprint peak.
#[cfg(target_os = "macos")]
pub fn current_footprint_and_peak_bytes() -> (Option<u64>, Option<u64>) {
    // mach/task_info.h: REV3 has 84 integer_t cells. phys_footprint starts
    // at cell 36 (u64 index 18), ledger_phys_footprint_peak at cell 42 (index 21).
    let mut info = [0_u64; 42];
    let mut count = TASK_VM_INFO_REV3_COUNT;
    #[expect(
        deprecated,
        reason = "libc's Mach task accessor avoids an extra FFI dependency"
    )]
    // SAFETY: mach_task_self() names this process. task_info writes at most
    // count integer_t cells into the aligned 42-u64 buffer. The parser checks
    // the returned count before reading either complete footprint field.
    let kr = unsafe {
        libc::task_info(
            libc::mach_task_self(),
            22, // TASK_VM_INFO
            info.as_mut_ptr().cast::<libc::integer_t>(),
            &mut count,
        )
    };
    macos_task_vm_footprint(kr, count, &info)
}

#[cfg(target_os = "linux")]
fn read_linux_rss(
    read_status: impl FnOnce() -> std::io::Result<String>,
) -> (Option<u64>, Option<u64>) {
    fn parse_kib(value: &str) -> Option<u64> {
        let mut parts = value.split_ascii_whitespace();
        let kib: u64 = parts.next()?.parse().ok()?;
        if parts.next()? != "kB" {
            return None;
        }
        kib.checked_mul(1024).filter(|bytes| *bytes > 0)
    }

    let Ok(status) = read_status() else {
        return (None, None);
    };
    let mut current = None;
    let mut peak = None;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            current = parse_kib(value);
        } else if let Some(value) = line.strip_prefix("VmHWM:") {
            peak = parse_kib(value);
        }
        if current.is_some() && peak.is_some() {
            break;
        }
    }
    (current, peak)
}

/// Current RSS and lifetime RSS high-water mark from one Linux status read.
#[cfg(target_os = "linux")]
pub fn current_rss_and_peak_bytes() -> (Option<u64>, Option<u64>) {
    // Linux fs/proc/task_mmu.c task_mem derives VmRSS and VmHWM from the
    // same exact counter sum, with VmHWM at least VmRSS.
    read_linux_rss(|| std::fs::read_to_string("/proc/self/status"))
}

/// Current process memory in bytes: physical footprint on macOS, resident
/// pages on Linux, and working set on Windows.
///
/// Distinct from [`sample_process`]'s first field, which is lifetime peak
/// (`ru_maxrss` / Windows `PeakWorkingSetSize`). Returns `None` on unsupported
/// OS or sample failure — never `Some(0)`.
pub fn current_resident_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        current_footprint_and_peak_bytes().0
    }
    #[cfg(target_os = "linux")]
    {
        current_rss_and_peak_bytes().0
    }
    #[cfg(windows)]
    {
        windows_memory_counters().and_then(|(current, _)| nonzero_resident(current))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

/// Count unique ESTABLISHED TCP names in `lsof -nP -iTCP` stdout.
/// One socket can appear twice (reader + writer fd); the NAME column
/// (`host:port->host:port`) is the connection.
pub fn parse_lsof_established(stdout: &str) -> usize {
    use std::collections::HashSet;
    let mut names = HashSet::new();
    for line in stdout.lines() {
        if !line.contains("ESTABLISHED") {
            continue;
        }
        let Some(tcp) = line.find("TCP ") else {
            continue;
        };
        let rest = &line[tcp + 4..];
        if let Some(name) = rest.split_whitespace().next() {
            names.insert(name);
        }
    }
    names.len()
}

/// Established TCP from this pid to `host:port`, via `lsof`. `None` if
/// `lsof` is missing. Empty match is `Some(0)` (`lsof` exits 1).
///
/// **Windows:** no TCP-count backend in this hop (`lsof` is unix-only).
/// Always `None` — do not shell out or fabricate zero.
pub fn count_tcp_to(host: &str, port: u16) -> Option<usize> {
    #[cfg(windows)]
    {
        let _ = (host, port);
        None
    }
    #[cfg(not(windows))]
    {
        let pid = std::process::id().to_string();
        let spec = format!("-iTCP@{host}:{port}");
        let output = std::process::Command::new("lsof")
            .args(["-nP", "-a", "-p", &pid, &spec])
            .output()
            .ok()?;
        Some(parse_lsof_established(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }
}
