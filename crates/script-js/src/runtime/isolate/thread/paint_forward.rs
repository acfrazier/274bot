use super::*;

/// A value Rust writes onto the host handle without running any JS.
pub(super) enum HostValue<'a> {
    Number(f64),
    Str(&'a str),
    Null,
}

/// Set `__rs2b0t_host[key]` through V8 directly: typed, no script eval.
/// `false` when the host handle is missing or the write failed.
pub(super) fn set_host_field(runtime: &mut Runtime, key: &str, value: HostValue<'_>) -> bool {
    crate::materialize::lineage_v8::enter_root(runtime, |runtime| {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        write_host_field(scope, key, value)
    })
}

/// Writes `value` onto the host handle's `key`; `false` when the handle is missing or the write
/// failed.
fn write_host_field(scope: &mut v8::PinScope<'_, '_>, key: &str, value: HostValue<'_>) -> bool {
    let global = scope.get_current_context().global(scope);
    let (Ok(host_key), Ok(field)) = (key_string(scope, "__rs2b0t_host"), key_string(scope, key))
    else {
        return false;
    };
    let Some(host) = global
        .get(scope, host_key.into())
        .and_then(|host| host.to_object(scope))
    else {
        return false;
    };
    let value: v8::Local<v8::Value> = match value {
        HostValue::Number(n) => v8::Number::new(scope, n).into(),
        HostValue::Str(s) => match v8::String::new(scope, s) {
            Some(s) => s.into(),
            None => return false,
        },
        HostValue::Null => v8::null(scope).into(),
    };
    host.set(scope, field.into(), value).is_some()
}

/// Record the eligible tick number on the host handle
/// (`__rs2b0t_host.tick`) before any of the tick's JS runs.
pub(super) fn record_tick(runtime: &mut Runtime, n: u64) {
    set_host_field(runtime, "tick", HostValue::Number(n as f64));
}

/// rs2b0t `ScriptRunner.paintBot` parity: `onPaint` runs only after `onStart` completed and while
/// in game (scene 2, local tile, stats ready) or detached. The host empties stats at logout and
/// session change, so the gate stays closed until the new session's first stat update.
pub(super) fn compat_may_paint(runner: &Runner) -> bool {
    runner.start_ok
        && crate::scene::observed::with(|scene| {
            let scene = scene.latest();
            match scene.ingame() {
                None => true,
                Some(ingame) => {
                    ingame
                        && scene.scene_state() == Some(2)
                        && scene.here().is_some()
                        && matches!(scene.stats(), Some(stats) if stats.ready)
                }
            }
        })
}

/// Forward the recorder's frame when it differs from the last, stamped with its session; it crosses
/// as the typed value with no codec round trip or per-reader copy.
pub(super) fn forward_paint_if_changed(
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    last: &mut Option<std::sync::Arc<script::paint::ScriptPaint>>,
    paint_generation: &std::sync::atomic::AtomicU64,
    mut frame: script::paint::ScriptPaint,
) {
    frame.generation = paint_generation.load(std::sync::atomic::Ordering::Acquire);
    if last.as_deref() == Some(&frame) {
        return;
    }
    let frame = std::sync::Arc::new(frame);
    *last = Some(std::sync::Arc::clone(&frame));
    if let Err(e) = crate::wire::cap_paint(&frame) {
        let _ = out.send(ThreadMsg::TickError {
            tick: n,
            generation,
            message: format!("paint: {e}"),
        });
        return;
    }
    let _ = out.send(ThreadMsg::Work(WorkMsg::Paint(frame)));
}

/// Drop an unconsumed one-shot so a later paint cannot return a stale id.
pub(super) fn clear_unconsumed_paint_click(runtime: &mut Runtime) {
    set_host_field(runtime, "paintClick", HostValue::Null);
}

const COMPAT_PAUSE_CONTROL_ID: &str = "__rs2b0t.pause";
const COMPAT_STOP_CONTROL_ID: &str = "__rs2b0t.stop";

fn bind_compat_host_controls(frame: &mut script::paint::ScriptPaint) {
    for button in &mut frame.buttons {
        match button.id.as_str() {
            COMPAT_PAUSE_CONTROL_ID => {
                button.host_control = Some(script::paint::HostControl::PauseResume);
            }
            COMPAT_STOP_CONTROL_ID => {
                button.host_control = Some(script::paint::HostControl::Stop);
            }
            _ => {}
        }
    }
}

/// The user `Paint.end` record. Read on its own terms: a malformed record
/// is logged without losing the rest of the after-tick read.
pub(super) struct PaintRecord(pub(super) Result<Option<script::paint::ScriptPaint>, String>);

impl<'de> serde::Deserialize<'de> for PaintRecord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut parsed =
            Option::<script::paint::ScriptPaint>::deserialize(d).map_err(|e| e.to_string());
        if let Ok(Some(frame)) = &mut parsed {
            bind_compat_host_controls(frame);
        }
        Ok(Self(parsed))
    }
}
