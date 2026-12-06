//! Bank hint hydration handles and the watermark that fences stale observations.

use super::*;
use crate::local_state::{LocalStateService, ReadbackTicket};
use api::local_state::{BankHint, DomainEdit, DomainIdentity, SubmitReceipt};

/// The full account and content key, resolved once off the slot pump.
#[derive(PartialEq, Eq)]
pub(crate) struct BankHintBinding {
    identity: DomainIdentity,
    key: StoreKey,
}

impl BankHintBinding {
    pub(crate) fn new(identity: DomainIdentity) -> Self {
        assert_eq!(identity.domain(), LocalStateDomain::BankHints);
        let key = StoreKey::of(&identity).expect("a bank identity has a store");
        Self { identity, key }
    }

    pub(crate) fn identity(&self) -> &DomainIdentity {
        &self.identity
    }
}

/// A receipt for one session's read. Polling always uses the same bound
/// identity, and the slot must check both generations before applying it.
#[derive(Clone)]
pub(crate) struct BankHydration {
    binding: Arc<BankHintBinding>,
    session: u64,
    observation: u64,
    ticket: ReadbackTicket,
}

impl BankHydration {
    pub(crate) fn matches(
        &self,
        binding: &BankHintBinding,
        session: u64,
        observation: u64,
    ) -> bool {
        self.binding.as_ref() == binding
            && self.session == session
            && self.observation == observation
    }
}

/// Only this small watermark survives cache eviction. No hint rows or
/// request settlements are kept here.
#[derive(Default)]
pub(in crate::local_state) struct BankWatermark {
    pub(in crate::local_state) observation: u64,
    pub(in crate::local_state) attempt: Option<(u64, RequestId)>,
    /// A known absent head has no durable version. Its synthetic cache
    /// version can change on eviction without an outside write.
    pub(in crate::local_state) head: Option<StoreVersion>,
    pub(in crate::local_state) head_read: bool,
    /// Observations at or below this order must not cross an outside change.
    pub(in crate::local_state) fence: u64,
    pub(in crate::local_state) expected: Option<StoreVersion>,
}

impl BankWatermark {
    pub(in crate::local_state) fn version_conflict(&self) -> ErrorCode {
        ErrorCode::Conflict {
            expected: self.expected.unwrap_or(StoreVersion::INITIAL),
            found: self.head.unwrap_or(StoreVersion::INITIAL),
        }
    }
}

impl LocalStateService {
    pub(crate) fn start_bank_hydration(
        &self,
        binding: &Arc<BankHintBinding>,
        session: u64,
        observation: u64,
    ) -> Result<BankHydration, ErrorCode> {
        let domain = LocalStateDomain::BankHints;
        let mut state = self.shared.state.lock();
        if !self.is_open(domain) || state.shutdown {
            return Err(ErrorCode::NotReady { domain });
        }
        let ticket = self.enqueue_readback(&mut state, &binding.key)?;
        Ok(BankHydration {
            binding: Arc::clone(binding),
            session,
            observation,
            ticket,
        })
    }

    pub(crate) fn poll_bank_hydration(
        &self,
        hydration: &BankHydration,
    ) -> Option<Result<Option<DomainLease>, ErrorCode>> {
        self.finish_readback_key(
            &hydration.binding.identity,
            &hydration.binding.key,
            hydration.ticket,
            None,
        )
        .map(|result| result.map(lease_when_exists))
    }

    /// Called under the bank memory's write guard, at observation rather
    /// than at save. Relog and retry keep this stamp with the same rows.
    pub(crate) fn stamp_bank_observation(&self, binding: &BankHintBinding) -> u64 {
        let key = &binding.key;
        let mut state = self.shared.state.lock();
        let order = state.next_seq();
        if let Some(watermark) = state.bank_watermarks.get_mut(key) {
            watermark.observation = order;
            watermark.expected = watermark.head;
        } else {
            let cached = state.stores.get(key).and_then(|store| match &store.file {
                FileState::Read(cached) => Some(cached),
                _ => None,
            });
            let head = cached
                .filter(|cached| cached.digest.is_some())
                .map(|cached| cached.version);
            let head_read = cached.is_some();
            state.bank_watermarks.insert(
                key.clone(),
                BankWatermark {
                    observation: order,
                    head,
                    head_read,
                    expected: head,
                    ..BankWatermark::default()
                },
            );
        }
        order
    }

    pub(crate) fn submit_bank(
        &self,
        binding: &BankHintBinding,
        hint: BankHint,
        observation: u64,
    ) -> SubmitReceipt {
        let domain = LocalStateDomain::BankHints;
        if !self.is_open(domain) {
            return SubmitReceipt::Refused(ErrorCode::NotReady { domain });
        }
        if hint.identity() != binding.identity() || observation == 0 {
            return SubmitReceipt::Refused(ErrorCode::Validation {
                domain,
                reason: ValidationReason::Identity,
            });
        }
        self.submit_edit(DomainEdit::Bank(hint), &binding.key, observation)
    }

    pub(crate) fn is_bank_attempt(&self, binding: &BankHintBinding, request: RequestId) -> bool {
        self.shared
            .state
            .lock()
            .bank_watermarks
            .get(&binding.key)
            .is_some_and(|entry| {
                entry.attempt == Some((entry.observation, request))
                    && entry.observation > entry.fence
            })
    }
}
