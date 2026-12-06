use super::*;

/// The sequence number of a publication: `0` before the first publish, then
/// one more per publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct PublishSequence(u64);

impl PublishSequence {
    /// The raw sequence.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What a [`Notifier`] receives: the scope that published and the sequence
/// it published. No payload and no wake primitive: the notified party
/// re-reads the publication, so notifications may coalesce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notice {
    scope: Scope,
    sequence: PublishSequence,
}

impl Notice {
    /// The scope that published.
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The sequence that is now readable.
    pub const fn sequence(&self) -> PublishSequence {
        self.sequence
    }
}

/// The neutral wake-up a publication issues after its state is readable.
/// T1 maps it onto its park; other owners map it onto their own wait.
pub trait Notifier: Send + Sync {
    /// Called once per publish, after the published state is readable.
    fn notify(&self, notice: Notice);
}

struct Published<T> {
    sequence: PublishSequence,
    value: T,
}

/// A replaceable state cell with publish-before-notify semantics (§26 §2.5):
/// [`publish`](Self::publish) stores the new value and sequence, releases the
/// lock, and only then calls the notifier, so a reader woken by the notice
/// always observes that sequence or a later one.
pub struct Publication<T> {
    scope: Scope,
    inner: Mutex<Published<T>>,
}

impl<T> Publication<T> {
    /// A publication for `scope` holding `initial` at sequence 0.
    pub fn new(scope: Scope, initial: T) -> Self {
        Self {
            scope,
            inner: Mutex::new(Published {
                sequence: PublishSequence(0),
                value: initial,
            }),
        }
    }

    /// The scope this publication belongs to.
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Publish `value`, then notify. Returns the new sequence. Once the
    /// sequence space is exhausted the publication is refused: the retained
    /// value and sequence stay as they were, `value` is dropped and no
    /// notice is issued, so observers never see a sequence go backwards.
    pub fn publish(
        &self,
        value: T,
        notifier: &dyn Notifier,
    ) -> Result<PublishSequence, IdentityError> {
        let sequence = {
            let mut published = self.inner.lock();
            let next = PublishSequence(checked_next(
                IdentityKind::PublishSequence,
                published.sequence.0,
            )?);
            published.sequence = next;
            published.value = value;
            next
        };
        notifier.notify(Notice {
            scope: self.scope,
            sequence,
        });
        Ok(sequence)
    }

    /// Read the current value and its sequence.
    pub fn read<R>(&self, f: impl FnOnce(PublishSequence, &T) -> R) -> R {
        let published = self.inner.lock();
        f(published.sequence, &published.value)
    }

    /// The current sequence.
    pub fn sequence(&self) -> PublishSequence {
        self.inner.lock().sequence
    }
}

impl<T: fmt::Debug> fmt::Debug for Publication<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let published = self.inner.lock();
        f.debug_struct("Publication")
            .field("scope", &self.scope)
            .field("sequence", &published.sequence)
            .field("value", &published.value)
            .finish()
    }
}
