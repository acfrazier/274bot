//! The isolate-local recorder that the JavaScript host binds to, and the
//! wrapper functions that read and write it.

use std::cell::RefCell;

use super::{BoundFail, CanvasError, CanvasOp, CanvasRecorder, OnPaintOutcome};

// JavaScript retains its isolate-local recorder and wrapper outcome.
thread_local! {
    static RECORDER: RefCell<CanvasRecorder> = RefCell::new(CanvasRecorder::default());
    static OUTCOME: RefCell<Option<OnPaintOutcome>> = const { RefCell::new(None) };
}

/// Start a new per-call recorder (HTML 2D defaults).
pub fn begin() {
    RECORDER.with(|r| r.borrow_mut().reset());
    OUTCOME.with(|o| *o.borrow_mut() = None);
}

/// Record the wrapper's typed onPaint result (`0` ok, `1` missing, `2` error).
pub fn onpaint_done(kind: i64, message: Option<&str>) {
    let outcome = match kind {
        1 => OnPaintOutcome::Missing,
        2 => OnPaintOutcome::Error(message.unwrap_or("onPaint").to_string()),
        _ => OnPaintOutcome::Success,
    };
    OUTCOME.with(|o| *o.borrow_mut() = Some(outcome));
}

/// CSS `font` getter: the last accepted string.
pub fn font() -> String {
    RECORDER.with(|r| r.borrow().get_style("font").to_owned())
}

/// CSS `fillStyle` getter: the last accepted string. Empty once the fill is a
/// gradient handle, which `fill_gradient_id` reports instead.
pub fn fill_style() -> String {
    RECORDER.with(|r| r.borrow().get_style("fillStyle").to_owned())
}

/// The declared style getter (`get_style` on the paint ctx). Reads the
/// recorder, so a rejected assignment reads back as the previous value.
pub fn get_style(prop: &str) -> String {
    RECORDER.with(|r| r.borrow().get_style(prop).to_owned())
}

/// The declared numeric style getter.
pub fn get_number(prop: &str) -> f64 {
    RECORDER.with(|r| r.borrow().get_number(prop))
}

/// The gradient handle `fillStyle` currently holds, or -1 for a solid paint.
pub fn fill_gradient_id() -> i32 {
    RECORDER.with(|r| r.borrow().fill_gradient_id())
}

macro_rules! local_recorder {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*) => {
        $(pub fn $name($($arg: $ty),*) $(-> $result)? {
            RECORDER.with(|r| r.borrow_mut().$name($($arg),*))
        })*
    };
}

local_recorder! {
    fn set_style(prop: &str, value: &str);
    fn set_number(prop: &str, value: f64);
    fn set_fill_gradient(id: u32);
    fn fill_rect(x: f64, y: f64, w: f64, h: f64);
    fn fill_text(text: &str, x: f64, y: f64);
    fn save();
    fn restore();
    fn begin_path();
    fn close_path();
    fn move_to(x: f64, y: f64);
    fn line_to(x: f64, y: f64);
    fn quadratic_curve_to(cx: f64, cy: f64, x: f64, y: f64);
    fn arc(x: f64, y: f64, r: f64, start: f64, end: f64, ccw: bool) -> Result<(), CanvasError>;
    fn fill();
    fn stroke();
    fn clip();
    fn create_linear(x0: f64, y0: f64, x1: f64, y1: f64) -> Result<u32, CanvasError>;
    fn create_radial(x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Result<u32, CanvasError>;
    fn add_color_stop(id: u32, offset: f64, color: &str) -> Result<(), CanvasError>;
    fn take() -> Take;
}

#[cfg(feature = "canvas-raster")]
local_recorder! {
    fn measure_text(text: &str) -> Result<f64, CanvasError>;
}

pub struct Take {
    pub ops: Vec<CanvasOp>,
    pub overflow: bool,
    pub fail: Option<&'static str>,
}

#[cfg(feature = "canvas-raster")]
impl Take {
    pub(super) fn fail_message(&self) -> Option<&'static str> {
        self.fail
    }
}

#[cfg(feature = "canvas-raster")]
pub(super) fn take_outcome() -> OnPaintOutcome {
    OUTCOME.with(|o| o.borrow_mut().take().unwrap_or(OnPaintOutcome::Success))
}

/// The failure text a bound breach reports to the host.
pub(super) fn bound_fail_message(kind: BoundFail) -> &'static str {
    match kind {
        BoundFail::Ops => "canvas: exceeded 256 ops",
        BoundFail::Text => "canvas: text exceeds 512 byte cap",
        BoundFail::Save => "canvas: exceeded save depth",
        BoundFail::PathSegs => "canvas: exceeded path segments",
        BoundFail::Gradients => "canvas: exceeded gradients",
        BoundFail::GradStops => "canvas: exceeded gradient stops",
        BoundFail::Clips => "canvas: exceeded clip paths",
        BoundFail::LineWidth => "canvas: exceeded line width",
        BoundFail::ShadowBlur => "canvas: exceeded shadow blur",
        BoundFail::Align => "canvas: invalid textAlign/textBaseline",
    }
}
