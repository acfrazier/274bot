//! Answers, decisions, prompts and request clearing on the seat.

use super::*;

impl<R> GameplaySeat<R> {
    pub fn manual_walk(&mut self, id: RequestId) -> Result<(), SeatError> {
        if self.held || self.entry(id).is_none() {
            return Ok(());
        }
        let mut children = [None; MAX_LIVE];
        let mut count = 0;
        self.subtree_leaf_first(id, &mut children, &mut count);
        for child in children.into_iter().flatten() {
            let at = self
                .live
                .iter()
                .position(|entry| entry.id == child)
                .expect("walk descendant live");
            let kind = self.live[at].kind;
            let session = self.captured_session(child);
            let parent = self.live.remove(at).parent;
            self.clear_request_state(child);
            self.revoke_leases(child);
            self.publish_live(
                child,
                SeatTerminal::Aborted(AbortReason::ParentAborted),
                parent,
                session,
                true,
            )?;
            self.retire_walk_terminal(child, kind);
        }
        self.complete_entry(id, SeatTerminal::Done, true)
    }

    pub fn cancel(&mut self, id: RequestId, reason: CallbackCancelReason) -> Result<(), SeatError> {
        if self.held {
            return Ok(());
        }
        if self.entry(id).is_none() {
            self.late_controls += 1;
            return Ok(());
        }
        match reason {
            CallbackCancelReason::HookThrew => self.complete_entry(id, SeatTerminal::Failed, false),
            CallbackCancelReason::ParentAborted => self.revoke(id, AbortReason::ParentAborted),
        }
    }

    pub fn decide_with_answer(
        &mut self,
        id: RequestId,
        seq: DecisionSequence,
        answer: Vec<u8>,
    ) -> SeatDecisionStatus {
        if self.held {
            return SeatDecisionStatus::Held;
        }
        let Some(entry) = self.live.iter_mut().find(|entry| entry.id == id) else {
            self.late_controls += 1;
            return SeatDecisionStatus::Late;
        };
        let raw = seq.get();
        if raw <= entry.decisions_consumed {
            self.late_controls += 1;
            return SeatDecisionStatus::Late;
        }
        if entry.prompt != Some(raw)
            || entry.decisions_consumed.checked_add(1) != Some(raw)
            || answer.len() > api::script_contract::MAX_START_CHARGE
        {
            return SeatDecisionStatus::Invalid;
        }
        entry.prompt = None;
        entry.decisions_consumed = raw;
        self.prompts.retain(|prompt| prompt.id != id);
        self.answers.push(SeatAnswer { id, seq, answer });
        self.answer_seq = self.answer_seq.saturating_add(1);
        SeatDecisionStatus::Consumed
    }

    /// Direct model-style producer for seat unit tests. Product prompts
    /// require family-owned point/arguments through `prompt_with_details`.
    #[cfg(test)]
    pub fn decide(&mut self, id: RequestId, seq: u32) {
        let _ = self.decide_with_answer(
            id,
            DecisionSequence::from_raw(seq).expect("test decision sequence"),
            Vec::new(),
        );
    }

    /// Mint a level-triggered prompt from a real native family, retaining its
    /// bounded binary arguments until the matching decision or terminal.
    pub fn prompt_with_details(
        &mut self,
        id: RequestId,
        point: PromptPoint,
        args: &[u8],
    ) -> Result<DecisionSequence, SeatError> {
        if self.held {
            return Err(SeatError::Held);
        }
        if self.stopped {
            return Err(SeatError::InvalidAuthority);
        }
        if args.len() > api::script_contract::PROMPT_ARGS_MAX_BYTES {
            return Err(SeatError::PromptTooLarge);
        }
        if self.answers.iter().any(|answer| answer.id == id) {
            return Err(SeatError::AwaitingDecision);
        }
        let entry = self
            .live
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or(SeatError::InvalidAuthority)?;
        if entry.prompt.is_some() {
            return Err(SeatError::AwaitingDecision);
        }
        let raw = entry
            .decisions_consumed
            .checked_add(1)
            .ok_or(SeatError::SequenceExhausted)?;
        let seq = DecisionSequence::from_raw(raw).ok_or(SeatError::SequenceExhausted)?;
        entry.prompt = Some(raw);
        self.prompts.push(SeatPrompt {
            id,
            seq,
            point,
            args: args.to_vec(),
        });
        self.answer_seq = self.answer_seq.saturating_add(1);
        Ok(seq)
    }

    pub fn prompt_payload(&self, id: RequestId) -> Option<&SeatPrompt> {
        self.prompts.iter().find(|prompt| prompt.id == id)
    }

    pub fn take_answer(&mut self, id: RequestId) -> Option<SeatAnswer> {
        let at = self.answers.iter().position(|answer| answer.id == id)?;
        Some(self.answers.remove(at))
    }

    #[cfg(test)]
    pub fn prompt(&mut self, id: RequestId) -> Result<Option<u32>, SeatError> {
        if self.held {
            return Err(SeatError::Held);
        }
        let Some(entry) = self.live.iter_mut().find(|entry| entry.id == id) else {
            return Ok(None);
        };
        if entry.prompt.is_none() {
            entry.prompt = Some(
                entry
                    .decisions_consumed
                    .checked_add(1)
                    .ok_or(SeatError::SequenceExhausted)?,
            );
        }
        Ok(entry.prompt)
    }

    pub(super) fn clear_request_state(&mut self, id: RequestId) {
        self.prompts.retain(|prompt| prompt.id != id);
        self.answers.retain(|answer| answer.id != id);
        if let Some(slot) = self
            .machine_phases
            .iter_mut()
            .find(|slot| matches!(slot, Some((owner, _)) if *owner == id))
        {
            *slot = None;
        }
    }

    pub(super) fn retire_walk_terminal(&mut self, id: RequestId, kind: NativeKind) {
        if kind != NativeKind::Walk {
            return;
        }
        if let Some(slot) = self.walk_releases.iter_mut().find(|slot| {
            matches!(slot, Some(reserved) if reserved.id == id && reserved.state != WalkReleaseState::Queued)
        }) {
            *slot = None;
        }
    }

    pub(super) fn roots(&self) -> usize {
        self.live
            .iter()
            .filter(|entry| entry.parent.is_none())
            .count()
    }

    pub(super) fn projected_leaves(
        &self,
        removed: &[Option<RequestId>],
        parent: Option<RequestId>,
    ) -> usize {
        self.live
            .iter()
            .filter(|entry| !removed.contains(&Some(entry.id)))
            .filter(|entry| {
                parent != Some(entry.id) && !self.has_live_child_outside(entry.id, removed)
            })
            .count()
            + 1
    }

    /// Whether a live row outside `removed` names `id` as its parent.
    fn has_live_child_outside(&self, id: RequestId, removed: &[Option<RequestId>]) -> bool {
        self.live
            .iter()
            .any(|child| !removed.contains(&Some(child.id)) && child.parent == Some(id))
    }
}
