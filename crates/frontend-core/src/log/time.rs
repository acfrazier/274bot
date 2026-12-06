//! Local calendar time from the OS clock, plus the log directory and the
//! default Save log… path under it.

use std::path::PathBuf;
#[cfg(not(windows))]
use std::time::SystemTime;

/// Local calendar time from the OS clock (one libc/Win32 call).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
}

impl LocalTime {
    pub(crate) fn now() -> Self {
        local_now()
    }

    /// `YYYYmmdd-HHMMSS` for file names.
    pub(crate) fn stamp(&self) -> String {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

#[cfg(unix)]
fn local_now() -> LocalTime {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    // SAFETY: `libc::tm` is plain old data for which all-zero bytes are a
    // valid value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: same contract as above: `secs` and `tm` are live locals, and the
    // returned pointer is only compared to null, never dereferenced.
    let ok = unsafe { !libc::localtime_r(&secs, &mut tm).is_null() };
    if !ok {
        return utc_from(now);
    }
    LocalTime {
        year: (tm.tm_year + 1900) as u32,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        millis: now.subsec_millis(),
    }
}

#[cfg(windows)]
fn local_now() -> LocalTime {
    #[repr(C)]
    struct SystemTime16 {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(time: *mut SystemTime16);
    }
    let mut t = SystemTime16 {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        millis: 0,
    };
    // SAFETY: GetLocalTime fills the SYSTEMTIME we own and cannot fail.
    unsafe { GetLocalTime(&mut t) };
    LocalTime {
        year: t.year.into(),
        month: t.month.into(),
        day: t.day.into(),
        hour: t.hour.into(),
        minute: t.minute.into(),
        second: t.second.into(),
        millis: t.millis.into(),
    }
}

#[cfg(not(any(unix, windows)))]
fn local_now() -> LocalTime {
    utc_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

/// UTC fallback when the local conversion is unavailable; Windows always has
/// a local time.
#[cfg(not(windows))]
fn utc_from(since_epoch: std::time::Duration) -> LocalTime {
    let secs = since_epoch.as_secs();
    let days = secs / 86_400;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant), proleptic Gregorian.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as u32;
    LocalTime {
        year,
        month,
        day,
        hour: (rem / 3_600) as u32,
        minute: (rem / 60 % 60) as u32,
        second: (rem % 60) as u32,
        millis: since_epoch.subsec_millis(),
    }
}

/// `~/.274bot/logs`.
pub fn logs_dir() -> PathBuf {
    script::bot_file("logs")
}

/// Default Save log… target: `~/.274bot/logs/<label>-<stamp>.log`.
pub fn default_save_path(label: &str) -> PathBuf {
    let safe: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    logs_dir().join(format!("{safe}-{}.log", LocalTime::now().stamp()))
}
