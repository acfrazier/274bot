use std::sync::Arc;

use mlua::Error;
use script::native::ScriptFailure;

use super::constants::{
    LATCH_MEMORY, LATCH_WATCHDOG, LOST_ERROR, MEMORY_ERROR, PHASE_HOOK, PHASE_LOAD,
};

/// A stack that the VM's C interface could not grow. That interface catches
/// the refused allocation and reports a stack overflow with no source
/// position (`VM/src/lapi.cpp:58-65,158-193` of the pinned VM).
const STACK_REFUSAL: &[u8] = b"stack overflow";
/// The same refusal behind the stack request of a library function
/// (`VM/src/laux.cpp:158-162`).
const LIBRARY_STACK_REFUSAL: &[u8] = b"stack overflow (";
/// The same refusal in `table.unpack` (`VM/src/ltablib.cpp:375-376`).
const UNPACK_REFUSAL: &[u8] = b"too many results to unpack";
/// A refusal text is one of the literals above after a source position of
/// the VM. Longer text is not read: a script can raise a string of any size.
const MAX_REFUSAL_TEXT: usize = 512;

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

/// Whether `text` is how the pinned VM reports a request that its allocator
/// refused. The count limit of the C stack is 1,000,000 slots (15.26 MiB at
/// 16 bytes a slot), which is under the 17 MiB allocator limit: a stack
/// request refuses on the allocator only when live heap and the growth
/// together pass that limit. A call-depth overflow of script code is not one:
/// it has a source position and no parenthesis.
pub(super) fn refusal_text(text: &[u8]) -> bool {
    let Some(line) = message_line(text) else {
        return false;
    };
    line == MEMORY_ERROR
        || line == STACK_REFUSAL
        || after_position(line, UNPACK_REFUSAL).is_some_and(<[u8]>::is_empty)
        || after_position(line, LIBRARY_STACK_REFUSAL).is_some()
}

/// The message of an error text: its first line, before the traceback that
/// the VM library adds at the host. `None` when that line is longer than a
/// message of the VM itself.
fn message_line(text: &[u8]) -> Option<&[u8]> {
    let head = &text[..text.len().min(MAX_REFUSAL_TEXT)];
    match head.iter().position(|byte| *byte == b'\n') {
        Some(end) => Some(&head[..end]),
        None if head.len() == text.len() => Some(head),
        None => None,
    }
}

/// The rest of `line` after `literal`, when `literal` starts the line or
/// follows the `source:line: ` position that the VM puts before a message.
fn after_position<'a>(line: &'a [u8], literal: &[u8]) -> Option<&'a [u8]> {
    let at = line
        .windows(literal.len())
        .position(|window| window == literal)?;
    (at == 0 || line[..at].ends_with(b": ")).then(|| &line[at + literal.len()..])
}

/// Whether a VM error holds a refused request: the memory error of the VM,
/// a stack that the VM library could not grow, or a refusal text.
pub(super) fn error_has_refusal(error: &Error) -> bool {
    match error {
        Error::MemoryError(_) | Error::StackError => true,
        Error::RuntimeError(message) => refusal_text(message.as_bytes()),
        Error::CallbackError { cause, .. } => error_has_refusal(cause),
        _ => false,
    }
}

/// Whether `text` is the error with which the VM replaces an error that it
/// could not handle. The replaced error can be a refused request.
pub(super) fn lost_text(text: &[u8]) -> bool {
    message_line(text) == Some(LOST_ERROR.as_bytes())
}

pub(super) fn error_has_lost_refusal(error: &Error) -> bool {
    match error {
        Error::RuntimeError(message) => lost_text(message.as_bytes()),
        Error::CallbackError { cause, .. } => error_has_lost_refusal(cause),
        _ => false,
    }
}
