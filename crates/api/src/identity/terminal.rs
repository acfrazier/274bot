use super::*;

/// Why a terminal could not be published or consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TerminalError {
    /// The terminal was already published; it is immutable.
    #[error("terminal already published")]
    AlreadyPublished,
    /// Nothing has been published yet.
    #[error("terminal not published")]
    NotPublished,
    /// The terminal was already consumed; custody transferred once.
    #[error("terminal already consumed")]
    AlreadyConsumed,
}

enum TerminalState<T> {
    Pending,
    Published(T),
    Consumed,
}

/// The one terminal of an accepted request (B03 §5; §26 §2.2): published
/// exactly once and immutable afterwards; borrowed by polling; consumed
/// exactly once, which transfers the result and acknowledges custody.
pub struct Terminal<T> {
    state: TerminalState<T>,
}

impl<T> Terminal<T> {
    /// A pending terminal.
    pub const fn new() -> Self {
        Self {
            state: TerminalState::Pending,
        }
    }

    /// Publish the terminal; a second publication is refused and changes
    /// nothing.
    pub fn publish(&mut self, value: T) -> Result<(), TerminalError> {
        match self.state {
            TerminalState::Pending => {
                self.state = TerminalState::Published(value);
                Ok(())
            }
            TerminalState::Published(_) | TerminalState::Consumed => {
                Err(TerminalError::AlreadyPublished)
            }
        }
    }

    /// Borrow the retained terminal without consuming it.
    pub const fn borrow(&self) -> Option<&T> {
        match &self.state {
            TerminalState::Published(value) => Some(value),
            TerminalState::Pending | TerminalState::Consumed => None,
        }
    }

    /// Consume the terminal, transferring its result once.
    pub fn consume(&mut self) -> Result<T, TerminalError> {
        match std::mem::replace(&mut self.state, TerminalState::Consumed) {
            TerminalState::Published(value) => Ok(value),
            TerminalState::Pending => {
                self.state = TerminalState::Pending;
                Err(TerminalError::NotPublished)
            }
            TerminalState::Consumed => Err(TerminalError::AlreadyConsumed),
        }
    }

    /// Whether nothing has been published yet.
    pub const fn is_pending(&self) -> bool {
        matches!(self.state, TerminalState::Pending)
    }

    /// Whether the terminal has been consumed.
    pub const fn is_consumed(&self) -> bool {
        matches!(self.state, TerminalState::Consumed)
    }
}

impl<T> Default for Terminal<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for Terminal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.state {
            TerminalState::Pending => f.write_str("Terminal::Pending"),
            TerminalState::Published(value) => {
                f.debug_tuple("Terminal::Published").field(value).finish()
            }
            TerminalState::Consumed => f.write_str("Terminal::Consumed"),
        }
    }
}

/// Why an accepted request was cancelled rather than completed or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cancellation {
    /// The operator (or its owner on the operator's behalf) withdrew it.
    Operator,
    /// A newer replaceable request of the same identity took its place.
    Superseded,
    /// Its scope ended: the session, run or execution it was issued under is
    /// no longer current.
    ScopeInvalidated,
    /// The slot or process is shutting down.
    Shutdown,
}

/// The neutral terminal of an accepted request (B03; §26 §2.2): exactly one
/// of completed with the family result, failed with the family error, or
/// cancelled with a neutral reason. Domain outcomes such as "no path" are
/// family results, not failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settlement<T, E> {
    /// The request completed; `T` is the family result.
    Completed(T),
    /// The request failed; `E` is the family error.
    Failed(E),
    /// The request was cancelled before it completed.
    Cancelled(Cancellation),
}

impl<T, E> Settlement<T, E> {
    /// Whether this is a completion.
    pub const fn is_completed(&self) -> bool {
        matches!(self, Self::Completed(_))
    }

    /// The cancellation reason, if cancelled.
    pub const fn cancellation(&self) -> Option<Cancellation> {
        match self {
            Self::Cancelled(reason) => Some(*reason),
            Self::Completed(_) | Self::Failed(_) => None,
        }
    }
}
