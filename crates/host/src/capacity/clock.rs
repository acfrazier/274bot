//! The per-service clock: run-queue wait on Linux, the thread's CPU time
//! elsewhere, and the timed-wake overshoot where neither exists.

use api::host_log;
use api::hostlog::{Category, Level};
#[cfg(feature = "test-support")]
use std::sync::atomic::Ordering;
use std::time::Duration;

/// What a slot reads at each service to find its scheduling delay.
pub(super) enum Clock {
    /// Cumulative run-queue wait of this thread.
    #[cfg(target_os = "linux")]
    RunQueue(RunQueueStat),
    /// This thread's CPU time: the delay is the time off the CPU.
    ThreadCpu,
    /// None: the delay is the slot loop's timed-wait overshoot.
    Overshoot,
}

/// One reading of a [`Clock`].
pub(super) enum Reading {
    /// Cumulative run-queue wait. Only Linux (schedstat) constructs it.
    #[cfg(target_os = "linux")]
    Waited(Duration),
    /// Cumulative CPU time of the thread.
    Cpu(Duration),
    /// Nothing to read: use the overshoot.
    None,
}

impl Reading {
    /// The cumulative total either clock reports, if it read anything.
    pub(super) fn total(&self) -> Option<Duration> {
        match *self {
            #[cfg(target_os = "linux")]
            Self::Waited(total) => Some(total),
            Self::Cpu(total) => Some(total),
            Self::None => None,
        }
    }
}

#[cfg(feature = "test-support")]
pub(super) static FORCE_OFF_CPU: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Slot threads bound after this measure time off the CPU (the macOS and
/// Windows measure) even where Linux keeps run-queue wait, so that measure
/// runs live on Linux. Test builds only.
#[cfg(feature = "test-support")]
pub fn force_off_cpu_measure() {
    FORCE_OFF_CPU.store(true, Ordering::Relaxed);
}

impl Clock {
    /// Run-queue wait where the kernel keeps it; else the thread's CPU
    /// time; else nothing. Call on the slot thread (both are that
    /// thread's).
    pub(super) fn for_this_thread() -> Self {
        #[cfg(feature = "test-support")]
        let forced = FORCE_OFF_CPU.load(Ordering::Relaxed);
        #[cfg(not(feature = "test-support"))]
        let forced = false;
        #[cfg(target_os = "linux")]
        if !forced {
            if let Some(stat) = RunQueueStat::open() {
                log_source_once("run-queue wait (Linux schedstat)");
                return Self::RunQueue(stat);
            }
        }
        if thread_cpu_time().is_some() {
            log_source_once(if forced {
                "time off the CPU (thread CPU clock; forced by a test)"
            } else {
                "time off the CPU (thread CPU clock)"
            });
            return Self::ThreadCpu;
        }
        log_source_once("timed-wake overshoot");
        Self::Overshoot
    }

    pub(super) fn read(&self) -> Reading {
        match self {
            #[cfg(target_os = "linux")]
            Self::RunQueue(stat) => stat
                .waited()
                .map_or(Reading::None, |total| Reading::Waited(total)),
            Self::ThreadCpu => thread_cpu_time().map_or(Reading::None, Reading::Cpu),
            Self::Overshoot => Reading::None,
        }
    }

    /// This thread's CPU time, for a clock that measures time off the CPU;
    /// no read at all for the others.
    pub(super) fn cpu(&self) -> Option<Duration> {
        match self {
            Self::ThreadCpu => thread_cpu_time(),
            _ => None,
        }
    }
}

/// Time off the CPU: the `wall` time between two services that the thread
/// neither ran (`cpu`) nor spent in waits of its own (`own_waits`).
pub(super) fn off_cpu(wall: Duration, cpu: Duration, own_waits: Duration) -> Duration {
    wall.saturating_sub(cpu).saturating_sub(own_waits)
}

/// CPU time this thread has run (user + system).
#[cfg(unix)]
pub(crate) fn thread_cpu_time() -> Option<Duration> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    #[expect(
        unused_doc_comments,
        reason = "SAFETY comment for kiss-ai compatibility"
    )]
    /// SAFETY: `ts` is a valid out pointer; the clock id is a constant.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    (rc == 0).then(|| {
        Duration::new(
            u64::try_from(ts.tv_sec).unwrap_or(0),
            u32::try_from(ts.tv_nsec).unwrap_or(0),
        )
    })
}

/// CPU time this thread has run (kernel + user, 100 ns units).
#[cfg(windows)]
pub(crate) fn thread_cpu_time() -> Option<Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    #[expect(
        unused_doc_comments,
        reason = "SAFETY comment for kiss-ai compatibility"
    )]
    /// SAFETY: the pseudo-handle names this thread and needs no closing; the
    /// four out pointers are valid.
    let ok = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    (ok != 0).then(|| Duration::from_nanos((ticks(kernel) + ticks(user)).saturating_mul(100)))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn thread_cpu_time() -> Option<Duration> {
    None
}

fn log_source_once(source: &str) {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        host_log!(
            Category::Lifecycle,
            Level::Info,
            "host capacity: measuring each bot's {source}"
        );
    });
}

/// This thread's `/proc/thread-self/schedstat`, kept open: one `pread`
/// per read, no allocation.
#[cfg(target_os = "linux")]
struct RunQueueStat(std::fs::File);

#[cfg(target_os = "linux")]
impl RunQueueStat {
    /// `None` when the file is missing or the kernel does not keep the
    /// counters (older kernels then report `0 0 0`; a thread that is running
    /// has been switched in at least once). The CPU-time field is no test:
    /// it can still read 0 on a thread that has only just started.
    fn open() -> Option<Self> {
        let stat = Self(std::fs::File::open("/proc/thread-self/schedstat").ok()?);
        let [_, _, slices] = stat.read()?;
        (slices > 0).then_some(stat)
    }

    fn read(&self) -> Option<[u64; 3]> {
        use std::os::unix::fs::FileExt;
        let mut buf = [0u8; 80];
        let n = self.0.read_at(&mut buf, 0).ok()?;
        parse_schedstat(&buf[..n])
    }

    fn waited(&self) -> Option<Duration> {
        self.read().map(|[_, wait, _]| Duration::from_nanos(wait))
    }
}

/// One ASCII digit appended to the accumulator; `None` when `b` is not a
/// digit.
#[cfg(target_os = "linux")]
fn digit(acc: u64, b: u8) -> Option<u64> {
    b.is_ascii_digit()
        .then_some(())
        .and_then(|()| acc.checked_mul(10)?.checked_add(u64::from(b - b'0')))
}

/// One whitespace-separated schedstat field as a `u64`; `None` when it is
/// not all ASCII digits.
#[cfg(target_os = "linux")]
fn parse_field(field: &[u8]) -> Option<u64> {
    field.iter().try_fold(0u64, |acc, &b| digit(acc, b))
}

/// `"<cpu ns> <run-queue wait ns> <timeslices>\n"`.
#[cfg(target_os = "linux")]
fn parse_schedstat(bytes: &[u8]) -> Option<[u64; 3]> {
    let mut fields = bytes
        .split(|b| b.is_ascii_whitespace())
        .filter(|field| !field.is_empty())
        .map(parse_field);
    Some([fields.next()??, fields.next()??, fields.next()??])
}
