//! Resource display formatting: CPU, bytes, rates, bot counts, and the
//! background-bots acknowledgement helpers.

/// The CPU line and percent for one delta: `busy` cores busy over `wall`
/// seconds across `cores`. The header line, e.g.
/// `12%`. `None` (still measuring) when no wall time passed.
pub fn cpu_from_delta(cpu_secs: f64, wall_secs: f64, cores: u32) -> Option<(String, String)> {
    if wall_secs <= 0.0 {
        return None;
    }
    let busy = cpu_secs / wall_secs;
    let percent = 100.0 * busy / f64::from(cores.max(1));
    Some((
        format!("{busy:.1} cores ({percent:.0}% of {cores})"),
        format!("{percent:.0}%"),
    ))
}

/// Bytes in the nearest unit: B under 1 KB, then KB, MB, GB.
pub fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    let kb = 1024.0;
    let mb = kb * 1024.0;
    let gb = mb * 1024.0;
    if b < kb {
        format!("{b:.0} B")
    } else if b < mb {
        format!("{:.0} KB", b / kb)
    } else if b < gb {
        format!("{:.1} MB", b / mb)
    } else {
        format!("{:.2} GB", b / gb)
    }
}

pub(crate) fn format_rate(bytes_per_sec: f64) -> String {
    let kb = 1024.0;
    let mb = kb * 1024.0;
    if bytes_per_sec < kb {
        format!("{bytes_per_sec:.0} B/s")
    } else if bytes_per_sec < mb {
        format!("{:.1} KB/s", bytes_per_sec / kb)
    } else {
        format!("{:.1} MB/s", bytes_per_sec / mb)
    }
}

/// `"{n} bots ({ingame} in game)"`, singular `bot` for one. The count is
/// the clients in game; it says nothing about their scripts.
pub fn format_bots(n: usize, ingame: usize) -> String {
    let noun = if n == 1 { "bot" } else { "bots" };
    format!("{n} {noun} ({ingame} in game)")
}

/// The background-bot count: `1 other`, `3 others`.
pub fn format_background(n: usize) -> String {
    if n == 1 {
        "1 other".into()
    } else {
        format!("{n} others")
    }
}

/// Whether the operator dismissed the background-bots notice for good.
pub fn background_bots_acked(preferences: &crate::prefs::UiPreferences) -> bool {
    host_play::background_bots_acked(preferences.inner())
}

/// Clear a banner line a failed background-bots acknowledgement left.
pub fn clear_background_bots_ack_error(error: &mut Option<String>) {
    host_play::clear_background_bots_ack_error(error);
}
