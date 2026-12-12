//! Panel frame heartbeat. The watcher lives in `frontend-core` and is off
//! in release builds.

pub(crate) fn beat() {
    frontend_core::frame_watch::beat("panel");
}

pub(crate) fn park() {
    frontend_core::frame_watch::park("panel");
}
