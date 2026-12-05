use mlua::{ffi, Error, Lua};

#[rustfmt::skip]
unsafe extern "C-unwind" fn step(state: *mut ffi::lua_State, _debug: *mut ffi::lua_Debug) {
    /// SAFETY: `enable` installs this hook on the main state before any
    /// coroutine exists. `exec_raw` and each `Thread::resume` hold mlua's
    /// reentrant state lock. A resume holds that lock for the full entry, so
    /// another thread cannot change the callback table while this hook reads
    /// it. The VM-owned watchdog interrupt outlives every entry. The `-1`
    /// argument selects mlua's non-GC path. Its `used_memory` check re-enters
    /// the same lock on this thread. The callback returns `Continue`, never
    /// `Yield`. No Rust value with a destructor crosses this C-unwind callback
    /// or `lua_error`. If the interrupt is absent, this hook errors before the
    /// next Luau instruction.
    #[expect(unused_doc_comments, reason = "SAFETY comment for kiss-ai compatibility")]
    unsafe {
        let callbacks = ffi::lua_callbacks(state);
        if let Some(interrupt) = (*callbacks).interrupt {
            interrupt(state, -1);
        } else {
            ffi::lua_pushnil(state);
            ffi::lua_error(state);
        }
    }
}

#[rustfmt::skip]
pub(super) fn enable(lua: &Lua) -> mlua::Result<()> {
    let mut installed = false;
    /// SAFETY: `exec_raw` holds this VM's mlua lock and restores its stack. The
    /// main state is live, and no chunk or coroutine has run yet. The callback
    /// table and main state are VM-owned; later coroutines inherit single-step.
    #[expect(unused_doc_comments, reason = "SAFETY comment for kiss-ai compatibility")]
    unsafe {
        lua.exec_raw::<()>((), |state| {
            let callbacks = ffi::lua_callbacks(state);
            if (*callbacks).interrupt.is_some() {
                (*callbacks).debugstep = Some(step);
                ffi::lua_singlestep(state, 1);
                installed = true;
            }
        })?;
    }
    if installed {
        Ok(())
    } else {
        Err(Error::runtime(
            "single-step mode requires the installed watchdog interrupt",
        ))
    }
}
