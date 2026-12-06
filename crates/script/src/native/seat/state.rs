//! Seat row state: construction, live and result views, page counts and answer bookkeeping.

use super::*;

impl<R> GameplaySeat<R> {
    pub fn new(run: RunKey) -> Self {
        Self {
            run,
            live: Vec::with_capacity(MAX_LIVE),
            prompts: Vec::with_capacity(MAX_LIVE),
            answers: Vec::with_capacity(MAX_LIVE),
            machine_phases: [None; MAX_LIVE],
            results: Vec::with_capacity(MAX_RESULTS),
            revoked: Vec::with_capacity(REVOKED_RING),
            isolate_floor: RequestId::ISOLATE_FIRST,
            host_floor: RequestId::HOST_FIRST,
            max_isolate: 0,
            max_host: RequestId::HOST_FIRST - 1,
            mirror_revoked: Vec::with_capacity(MAX_ENCODED_GAMEPLAY),
            mirror_floor: RequestId::ISOLATE_FIRST,
            max_mirror: 0,
            mirror_revokes_consumed: 0,
            next_seq: 0,
            consumed_seq: 0,
            queued: VecDeque::with_capacity(MAX_INTERACT_REQS + MAX_WALK_RELEASES + 3),
            in_flight: Vec::with_capacity(MAX_ENCODED_GAMEPLAY + MAX_WALK_RELEASES + 3),
            walk_releases: [None; MAX_WALK_RELEASES],
            gather_release: false,
            combat_release: false,
            held: false,
            stopped: false,
            dropped: 0,
            late_controls: 0,
            answer_seq: 0,
            answer_dispatched: 0,
            terminal_dispatched: 0,
            page_counts: SeatPageCounts::default(),
        }
    }

    pub fn run(&self) -> RunKey {
        self.run
    }

    pub fn live(&self) -> &[SeatEntry] {
        &self.live
    }

    pub fn results(&self) -> &[SeatResult] {
        &self.results
    }
    /// Adapter-only phase of a live in-isolate machine. Stored in a fixed
    /// table so a host page never guesses Waiting from stale JS state.
    pub fn machine_phase(&self, id: RequestId) -> Option<NativePhase> {
        self.machine_phases
            .iter()
            .flatten()
            .find(|(owner, _)| *owner == id)
            .map(|(_, phase)| *phase)
    }

    pub fn set_machine_phase(
        &mut self,
        id: RequestId,
        phase: NativePhase,
    ) -> Result<(), SeatError> {
        if self.entry(id).is_none() {
            return Ok(());
        }
        if let Some(slot) = self
            .machine_phases
            .iter_mut()
            .find(|slot| matches!(slot, Some((owner, _)) if *owner == id))
        {
            *slot = Some((id, phase));
            return Ok(());
        }
        let slot = self
            .machine_phases
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(SeatError::Capacity)?;
        *slot = Some((id, phase));
        Ok(())
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn count_dropped(&mut self, count: usize) {
        self.dropped += count as u64;
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn reserved_releases(&self) -> usize {
        self.walk_releases.iter().flatten().count()
            + self.gather_release as usize
            + self.combat_release as usize
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// Count one attempted `SeatPage` dispatch for the receipt line.
    pub fn note_seat_page(&mut self, outcome: SeatPageOutcome) {
        let counts = &mut self.page_counts;
        let count = match outcome {
            SeatPageOutcome::Accepted => &mut counts.accepted,
            SeatPageOutcome::RefusedPage => &mut counts.refused_page,
            SeatPageOutcome::RefusedDispatch => &mut counts.refused_dispatch,
        };
        *count = count.saturating_add(1);
    }

    /// The `SeatPage` dispatch counts observe recorded so far.
    pub fn seat_page_counts(&self) -> SeatPageCounts {
        self.page_counts
    }

    /// How many answers wait for their owner runtime.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn untaken_answer_count(&self) -> usize {
        self.answers.len()
    }

    /// Changes to prompts, consumed decisions and published results since the
    /// seat was armed. Moves with each successful prompt post, each consumed
    /// decision and each published result. A held seat refuses all three, so
    /// it never moves while held.
    pub fn answer_seq(&self) -> u64 {
        self.answer_seq
    }

    /// The sequence of the newest published result.
    pub fn result_seq(&self) -> u64 {
        self.next_seq
    }

    /// The release floor: [`Self::result_seq`] when the last accepted seat
    /// answer dispatch was captured.
    pub fn terminal_dispatched(&self) -> u64 {
        self.terminal_dispatched
    }

    /// The `answer_seq` that the last accepted seat answer dispatch carried.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn answer_dispatched(&self) -> u64 {
        self.answer_dispatched
    }

    /// A page that carries an answer-page change is owed to the surface.
    pub fn answer_page_owed(&self) -> bool {
        self.answer_seq != self.answer_dispatched
    }

    /// Record that an accepted `SeatPage` dispatch carried every change up to
    /// `carried` and every result up to `carried_terminal`. The two counters
    /// move together and only here.
    pub fn mark_answer_dispatched(&mut self, carried: u64, carried_terminal: u64) {
        self.answer_dispatched = carried;
        self.terminal_dispatched = carried_terminal;
    }

    /// An answer waits for its owner runtime to take it.
    pub fn has_untaken_answers(&self) -> bool {
        !self.answers.is_empty()
    }

    pub fn has_rows(&self) -> bool {
        !self.queued.is_empty() || !self.in_flight.is_empty()
    }

    /// Walks still in seat custody, before a kept reset drops their gameplay.
    /// A host that had not dispatched them must tell the owning wait to make
    /// a new request after relog, rather than let it time out.
    pub fn undelivered_walk_ids(&self) -> impl Iterator<Item = RequestId> + '_ {
        self.queued
            .iter()
            .chain(&self.in_flight)
            .filter(|row| row.class == EmissionClass::Gameplay)
            .filter_map(|row| row.walk)
    }

    pub fn late_controls(&self) -> u64 {
        self.late_controls
    }

}
