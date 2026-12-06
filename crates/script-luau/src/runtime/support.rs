use std::fmt::{self, Write as _};
use std::sync::{Mutex, MutexGuard};

use mlua::{Function, Lua, LuaString, Table, Thread};
use script::canvas::CanvasRecorder;

use super::constants::MAX_ERROR_BYTES;

pub(super) fn bounded_display(value: &impl fmt::Display) -> String {
    let mut output = BoundedDisplay::new(MAX_ERROR_BYTES);
    let _ = write!(&mut output, "{value}");
    output.finish()
}

struct BoundedDisplay {
    value: String,
    max: usize,
    truncated: bool,
}

impl BoundedDisplay {
    fn new(max: usize) -> Self {
        Self {
            value: String::with_capacity(max.min(256)),
            max,
            truncated: false,
        }
    }

    fn finish(mut self) -> String {
        if self.truncated {
            const SUFFIX: &str = "…";
            while self.value.len() + SUFFIX.len() > self.max {
                self.value.pop();
            }
            self.value.push_str(SUFFIX);
        }
        self.value
    }
}

impl fmt::Write for BoundedDisplay {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.truncated {
            return Ok(());
        }
        let remaining = self.max.saturating_sub(self.value.len());
        if text.len() <= remaining {
            self.value.push_str(text);
            return Ok(());
        }
        let mut end = remaining;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.value.push_str(&text[..end]);
        self.truncated = true;
        Ok(())
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) struct ActiveVm {
    pub(super) lua: Lua,
    pub(super) api: Table,
    pub(super) frame: Table,
    pub(super) fallback: LuaString,
    pub(super) tick_function: Function,
    pub(super) tick_thread: Thread,
    pub(super) tick_needs_reset: bool,
    pub(super) tick_suspended: bool,
    pub(super) paint: Option<PaintHook>,
    pub(super) stop_function: Option<Function>,
    pub(super) stop_thread: Option<Thread>,
}

pub(super) struct PaintHook {
    pub(super) callback: Function,
    pub(super) entry: Function,
    pub(super) thread: Thread,
    pub(super) needs_reset: bool,
    pub(super) recorder: CanvasRecorder,
}

impl PaintHook {
    pub(super) fn new(lua: &Lua, callback: Function, entry: Function) -> mlua::Result<Self> {
        let thread = lua.create_thread(entry.clone())?;
        Ok(Self {
            callback,
            entry,
            thread,
            needs_reset: false,
            recorder: CanvasRecorder::default(),
        })
    }
}
