use std::sync::Arc;

use mlua::Error;
use script::native::ScriptFailure;

use super::constants::{LATCH_MEMORY, LATCH_WATCHDOG, LOST_ERROR, PHASE_HOOK, PHASE_LOAD};

pub(super) fn failure_from_error(code: &'static str, message: String) -> ScriptFailure {
    ScriptFailure {
        code: Arc::from(code),
        message: Arc::from(message),
    }
}

pub(super) fn failure_for_latch(latch: u8, phase: u8) -> ScriptFailure {
    match latch {
        LATCH_WATCHDOG => watchdog_failure(phase),
        LATCH_MEMORY => memory_failure(phase),
        _ => internal_failure(),
    }
}

fn watchdog_failure(phase: u8) -> ScriptFailure {
    ScriptFailure {
        code: Arc::from("luau-watchdog"),
        message: Arc::from(match phase {
            PHASE_HOOK => "onStop did not finish within 50 ms",
            PHASE_LOAD => "the load entry did not finish within 50 ms",
            _ => "the script did not yield within 600 ms",
        }),
    }
}

fn memory_failure(phase: u8) -> ScriptFailure {
    ScriptFailure {
        code: Arc::from("luau-memory"),
        message: Arc::from(match phase {
            PHASE_HOOK => "onStop used more than 16 MiB",
            PHASE_LOAD => "the load entry used more than 16 MiB",
            _ => "the script used more than 16 MiB",
        }),
    }
}

pub(super) fn internal_failure() -> ScriptFailure {
    lost_refusal_failure()
}

pub(super) fn lost_refusal_failure() -> ScriptFailure {
    failure_from_error(
        "luau-internal",
        "the VM lost an error while it handled another error".to_owned(),
    )
}

pub(super) fn error_has_memory(error: &Error) -> bool {
    match error {
        Error::MemoryError(_) => true,
        Error::CallbackError { cause, .. } => error_has_memory(cause),
        _ => false,
    }
}

pub(super) fn error_has_lost_refusal(error: &Error) -> bool {
    match error {
        Error::RuntimeError(message) => message == LOST_ERROR,
        Error::CallbackError { cause, .. } => error_has_lost_refusal(cause),
        _ => false,
    }
}
