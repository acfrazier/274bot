use std::sync::atomic::Ordering;

use mlua::thread::ThreadStatus;
use mlua::{Lua, Thread};
use script::native::ScriptFailure;

use super::constants::{
    LATCH_EMPTY, LATCH_INTERNAL, LATCH_MEMORY, LATCH_SELF_STOP, LATCH_WATCHDOG, PHASE_HOOK,
};
use super::state::RunState;
use super::support::bounded_display;

pub(super) enum EntryOutcome<T> {
    Returned(T),
    Yielded,
    UserError(String),
    SelfStop,
    Trip(ScriptFailure),
    InternalAfterSelfStop,
}

/// The VM, the run and the coroutine of one entry, plus its phase and wait
/// permission.
pub(super) struct EntryCall<'a> {
    pub(super) lua: &'a Lua,
    pub(super) state: &'a RunState,
    pub(super) thread: &'a Thread,
    pub(super) phase: u8,
    pub(super) allow_wait: bool,
}

/// Check the run before the resume, contain a panic of the resume, and map the
/// post-conditions to one outcome (`design-r3.md` rule X11).
pub(super) fn execute_entry<R: mlua::FromLuaMulti>(
    call: &EntryCall<'_>,
    args: impl mlua::IntoLuaMulti,
) -> EntryOutcome<R> {
    call.state.begin_entry(call.phase);
    let before = call.state.check_lua(call.lua);
    let resumed = before.and_then(|()| call.thread.resume::<R>(args));
    if let Err(error) = &resumed {
        call.state.observe_resume_error(error);
    }
    let after = call.state.check_lua(call.lua);
    let status = call.thread.status();
    call.state.end_entry();
    if let Some(outcome) = tripped_outcome(call, &after) {
        return outcome;
    }
    resumed_outcome(call, resumed, status)
}

fn resumed_outcome<R: mlua::FromLuaMulti>(
    call: &EntryCall<'_>,
    resumed: mlua::Result<R>,
    status: ThreadStatus,
) -> EntryOutcome<R> {
    match resumed {
        Err(error) => EntryOutcome::UserError(bounded_display(&error)),
        Ok(value) if status == ThreadStatus::Finished => EntryOutcome::Returned(value),
        Ok(_) if wait_yielded(call, status) => EntryOutcome::Yielded,
        Ok(_) if status == ThreadStatus::Resumable => {
            EntryOutcome::UserError("entry yielded outside api.wait".to_owned())
        }
        Ok(_) => {
            EntryOutcome::UserError("entry did not finish in a valid coroutine state".to_owned())
        }
    }
}

fn tripped_outcome<R>(call: &EntryCall<'_>, after: &mlua::Result<()>) -> Option<EntryOutcome<R>> {
    latch_outcome(call).or_else(|| after_outcome(call, after))
}

fn latch_outcome<R>(call: &EntryCall<'_>) -> Option<EntryOutcome<R>> {
    if let Some(failure) = call.state.hook_failure() {
        if call.phase == PHASE_HOOK {
            return Some(EntryOutcome::Trip(failure));
        }
    }
    let latch = call.state.latch.load(Ordering::Relaxed);
    if fatal_latch(latch) {
        return Some(EntryOutcome::Trip(call.state.failure()));
    }
    if call.state.vm_broken_after_self_stop.load(Ordering::Relaxed) {
        return Some(EntryOutcome::InternalAfterSelfStop);
    }
    if latch == LATCH_SELF_STOP && call.phase != PHASE_HOOK {
        return Some(EntryOutcome::SelfStop);
    }
    None
}

fn after_outcome<R>(call: &EntryCall<'_>, after: &mlua::Result<()>) -> Option<EntryOutcome<R>> {
    let Err(error) = after else {
        return None;
    };
    call.state.observe_resume_error(error);
    let latch = call.state.latch.load(Ordering::Relaxed);
    if latch != LATCH_EMPTY && latch != LATCH_SELF_STOP {
        return Some(EntryOutcome::Trip(call.state.failure()));
    }
    if call.phase == PHASE_HOOK {
        if let Some(failure) = call.state.hook_failure() {
            return Some(EntryOutcome::Trip(failure));
        }
    }
    None
}

fn wait_yielded(call: &EntryCall<'_>, status: ThreadStatus) -> bool {
    status == ThreadStatus::Resumable
        && call.allow_wait
        && call.state.wait_armed.load(Ordering::Relaxed)
}

pub(super) fn fatal_latch(latch: u8) -> bool {
    latch == LATCH_WATCHDOG || latch == LATCH_MEMORY || latch == LATCH_INTERNAL
}

pub(super) fn bounded_string(value: String) -> String {
    if value.len() <= super::constants::MAX_ERROR_BYTES {
        return value;
    }
    let mut end = super::constants::MAX_ERROR_BYTES.saturating_sub(3);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = value[..end].to_owned();
    bounded.push('…');
    bounded
}
