//! The loop every phased [`crate::machine`] row shares: run one phase after
//! another, without yielding, until a phase hands its step back.

use crate::machine::Step;

/// Runs `advance` until it returns the step the row hands back.
pub(crate) fn run_phases<T>(mut advance: impl FnMut() -> Option<Step<T>>) -> Step<T> {
    loop {
        if let Some(stop) = advance() {
            return stop;
        }
    }
}
