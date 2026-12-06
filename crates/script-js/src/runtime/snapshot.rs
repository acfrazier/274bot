//! FlatBuffer-to-V8 snapshot materialization and helpers.
//!
//! Builds `__rs2b0t_host.snapshot` on the isolate thread from decoded
//! FlatBuffers (delta merge, absent-vs-empty, object reuse). Also owns the
//! small V8 property helpers and native-event batch materialization used by
//! the tick loop. Lifecycle/teardown stays in `isolate`.

mod client;
mod collision;
mod entities;
mod fields;
mod keyframe;
mod native_events;
mod panels;
mod player;
mod rows;
mod settings;
mod walk;

pub(super) use fields::key_string;
pub(crate) use keyframe::materialize_snapshot;
pub(super) use native_events::dispatch_native_events;
pub(super) use settings::materialize_settings_bag;
