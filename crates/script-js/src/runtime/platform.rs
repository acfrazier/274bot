//! Process-wide JS engine initialization.
//!
//! QuickJS-ng needs no global platform, ICU bundle, or main-thread PKU setup;
//! [`bootstrap_v8_platform`] remains as a zero-cost compatibility entrypoint
//! for embedders (`host`, `frontend-core`).

use super::isolate::LoadIsolateError;

/// Initialize the JS engine platform once for this process (no-op on QuickJS-ng).
pub fn bootstrap_v8_platform() -> Result<(), LoadIsolateError> {
    Ok(())
}

pub(super) fn require_v8_platform() -> Result<(), LoadIsolateError> {
    Ok(())
}
