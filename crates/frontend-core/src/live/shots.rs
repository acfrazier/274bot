//! Shot-capture helpers and the external-loader constants the front ends read.
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Parse the optional live soak budget.
pub fn budget_s_from_env() -> Option<Duration> {
    scenario::budget_s_from_env()
}

/// Format the stable UTC shot-label timestamp.
pub fn shot_stamp_utc(now: std::time::SystemTime) -> String {
    scenario::shot::stamp_utc(now)
}

/// Create a unique shot directory for one headed live run.
pub fn create_shot_run_dir() -> Result<PathBuf, String> {
    scenario::shot::create_run_dir().map_err(|error| error.to_string())
}

/// Resolve a per-run shot directory under the explicit capture byte allowance.
pub fn shot_run_dir_path(max_path_bytes: usize) -> std::io::Result<PathBuf> {
    scenario::shot::run_dir_path_with_limit(max_path_bytes)
}

/// Resolve bounded shot output paths without creating directories or files.
pub fn shot_output_paths(
    directory: &Path,
    label: &str,
    now: std::time::SystemTime,
    max_path_bytes: usize,
) -> std::io::Result<(PathBuf, PathBuf)> {
    scenario::shot::shot_paths_at_with_limit(directory, label, now, max_path_bytes)
}

/// Resolve a recording child path without exceeding the existing product
/// representation envelope or growing an owned path beyond that admission.
pub fn record_output_path(directory: &Path, filename: &str) -> std::io::Result<PathBuf> {
    scenario::shot::bounded_child_path(directory, filename, scenario::shot::OUTPUT_PATH_BYTES)
}

/// Write a captured headed shot and its scenario JSON sidecar.
pub fn write_shot(
    directory: &Path,
    label: &str,
    rgba: &[u8],
    width: u32,
    height: u32,
    snapshot_json: &str,
) -> std::io::Result<PathBuf> {
    scenario::shot::write_shot(directory, label, rgba, width, height, snapshot_json)
}

#[cfg(feature = "js")]
/// Resolve the scenario's shared external-loader name.
pub fn external_loader_scenario_name() -> &'static str {
    host_play::external_loader::LIVE_SCENARIO
}

#[cfg(feature = "js")]
/// Resolve the external-loader command-line scenario token.
pub fn external_loader_live_name() -> &'static str {
    host_play::external_loader::LIVE_NAME
}

#[cfg(feature = "js")]
/// Stable terminal screenshot label for the external-loader proof.
pub fn external_loader_terminal_shot() -> &'static str {
    host_play::external_loader::TERMINAL_SHOT
}

#[cfg(feature = "js")]
/// Stable prereq screenshot label for the external-loader proof.
pub fn external_loader_prereq_shot() -> &'static str {
    host_play::external_loader::PREREQ_SHOT
}

#[cfg(feature = "js")]
/// Read the remaining external-loader names and limits used by the panel.
pub fn external_loader_script_name() -> &'static str {
    host_play::external_loader::SCRIPT_NAME
}

#[cfg(feature = "js")]
/// External loader's successful unchanged-reload result text.
pub fn external_loader_nothing_changed() -> &'static str {
    host_play::external_loader::NOTHING_CHANGED
}

#[cfg(feature = "js")]
/// External loader's stable frozen source digest.
pub fn external_loader_frozen_sha256() -> &'static str {
    host_play::external_loader::FROZEN_SHA256
}

#[cfg(feature = "js")]
/// External loader's bones item id.
pub fn external_loader_bones_id() -> i32 {
    host_play::external_loader::BONES_ID
}

#[cfg(feature = "js")]
/// External loader's prayer stat id.
pub fn external_loader_prayer_stat_id() -> i32 {
    host_play::external_loader::PRAYER_STAT_ID
}

#[cfg(feature = "js")]
/// External loader's required carried-bones count.
pub fn external_loader_bones_count() -> i32 {
    host_play::external_loader::BONES_COUNT
}

#[cfg(feature = "js")]
/// Resolve the external-loader source used by the proof.
pub fn resolve_external_loader_source(path: Option<&Path>) -> Result<PathBuf, String> {
    host_play::external_loader::resolve_source(path)
}

#[cfg(feature = "js")]
/// Freeze the external-loader source into an owned run-local path.
pub fn materialize_external_loader_source(path: &Path) -> Result<PathBuf, String> {
    host_play::external_loader::materialize_owned_source(path)
}

/// Count active TCP sockets to the selected live endpoint.
pub fn count_tcp_to(host: &str, port: u16) -> Option<usize> {
    host_play::count_tcp_to(host, port)
}

/// Count the process RSS used by the live stress proof.
pub fn process_rss_kib() -> u64 {
    host_play::sample_process().0
}
