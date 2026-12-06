//! Read-only accessors on the detached [`ServerOrderedInputSnapshot`] view.

use super::super::ContractKey;
use super::{
    ContinueExclusion, ContinueResetStage, ServerOrderedExpectation, ServerOrderedInputError,
    ServerOrderedInputSnapshot, ServerOrderedInputStamp, ServerOrderedPageStamp,
};

impl ServerOrderedInputSnapshot {
    /// Return the latest raw Client `PLAYER_INFO` generation, if initialized.
    /// This is not `GameSnapshot::tick()` or a native completion-evidence tick.
    pub fn observed_tick(self) -> Option<u32> {
        self.observed_tick
    }

    /// Return the session generation.
    pub fn session_generation(self) -> u64 {
        self.session_generation
    }

    /// Return the monotonic count of classified input packets.
    pub fn packet_count(self) -> u64 {
        self.packet_count
    }

    /// Return the USER_EVENT input epoch.
    pub fn input_epoch(self) -> u64 {
        self.input_epoch
    }

    /// Return the expectation invalidation generation.
    pub fn invalidation_epoch(self) -> u64 {
        self.invalidation_epoch
    }

    /// Return counts in USER_EVENT, CLIENT_EVENT, RESTRICTED_EVENT order.
    pub fn category_counts(self) -> [u32; 3] {
        self.category_counts
    }

    /// Return the active content expectation, if one remains stored.
    pub fn expectation(self) -> Option<ServerOrderedExpectation> {
        self.expectation
    }

    /// Return the current input binding stamp.
    pub fn stamp(self) -> ServerOrderedInputStamp {
        ServerOrderedInputStamp {
            session_generation: self.session_generation,
            input_epoch: self.input_epoch,
            invalidation_epoch: self.invalidation_epoch,
        }
    }

    /// Require the exact expectation from this detached snapshot.
    pub fn require_expectation(
        self,
        run_generation: u64,
        contract: ContractKey,
        phase: u8,
        predecessor_request_id: u64,
        now_tick: u32,
    ) -> Result<ServerOrderedExpectation, ServerOrderedInputError> {
        let expectation = self
            .expectation
            .ok_or(ServerOrderedInputError::MissingExpectation)?;
        if now_tick > expectation.expires_tick {
            return Err(ServerOrderedInputError::ExpiredExpectation);
        }
        if self.observed_tick.is_none()
            || expectation.run_generation != run_generation
            || expectation.input_epoch != self.input_epoch
            || expectation.invalidation_epoch != self.invalidation_epoch
            || expectation.contract != contract
            || expectation.phase != phase
            || expectation.predecessor_request_id != predecessor_request_id
        {
            return Err(ServerOrderedInputError::InvalidatedExpectation);
        }
        Ok(expectation)
    }

    /// Whether a page is already consumed by the active contract fence.
    pub fn continue_page_excluded(self, page: ServerOrderedPageStamp) -> bool {
        self.continue_exclusion.is_some_and(|fence| {
            fence.start_fingerprint == page.fingerprint
                || fence.consumed_phase_mask & (1u16 << page.phase) != 0
        })
    }

    /// Return the active continuation's selected content contract.
    pub fn continue_contract(self) -> Option<ContractKey> {
        self.continue_exclusion.map(|fence| fence.contract)
    }

    /// Return the current continuation reset stage.
    pub fn continue_reset_stage(self) -> ContinueResetStage {
        self.continue_exclusion
            .map_or(ContinueResetStage::Inactive, ContinueExclusion::reset_stage)
    }

    /// Return the current input binding stamp.
    pub fn current_tick(self) -> Option<u32> {
        self.observed_tick
    }
}
