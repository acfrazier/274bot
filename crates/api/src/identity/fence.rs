use super::*;

/// Why a fence rejected a completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FenceError<K: fmt::Debug> {
    /// The fence holds nothing: it was never armed or was revoked.
    #[error("completion stamped {stamped:?} rejected: the fence holds nothing")]
    Unarmed {
        /// The identity the rejected completion carried.
        stamped: K,
    },
    /// The completion carries an identity the owner no longer holds.
    #[error("completion stamped {stamped:?} rejected: the owner holds {current:?}")]
    Stale {
        /// The identity the owner holds now.
        current: K,
        /// The identity the rejected completion carried.
        stamped: K,
    },
}

impl<K: Copy + fmt::Debug> FenceError<K> {
    /// The identity the rejected completion carried.
    pub const fn stamped(&self) -> K {
        match self {
            Self::Unarmed { stamped } | Self::Stale { stamped, .. } => *stamped,
        }
    }

    /// The identity the owner holds now, if it holds one.
    pub const fn current(&self) -> Option<K> {
        match self {
            Self::Unarmed { .. } => None,
            Self::Stale { current, .. } => Some(*current),
        }
    }
}

/// The owner-side generation fence (B03 "Authority, cancellation and
/// ordering" 2–5; §26 §2.5): a completion is admitted only while it carries
/// exactly the identity the owner currently holds. Worker-side checks are an
/// optimisation; this check is the safety proof.
#[derive(Debug)]
pub struct Fence<K> {
    current: Option<K>,
}

impl<K: Copy + PartialEq + fmt::Debug> Fence<K> {
    /// A fence that admits nothing until armed.
    pub const fn new() -> Self {
        Self { current: None }
    }

    /// Hold `key`: completions stamped with it are admitted; every older
    /// stamp becomes stale.
    pub fn arm(&mut self, key: K) {
        self.current = Some(key);
    }

    /// Hold nothing: every completion is stale until the next arm.
    pub fn revoke(&mut self) {
        self.current = None;
    }

    /// The identity currently held.
    pub const fn current(&self) -> Option<K> {
        self.current
    }

    /// Admit a completion stamped `stamped`, or reject it.
    pub fn admit(&self, stamped: K) -> Result<K, FenceError<K>> {
        match self.current {
            Some(current) if current == stamped => Ok(stamped),
            Some(current) => Err(FenceError::Stale { current, stamped }),
            None => Err(FenceError::Unarmed { stamped }),
        }
    }
}

impl<K: Copy + PartialEq + fmt::Debug> Default for Fence<K> {
    fn default() -> Self {
        Self::new()
    }
}
