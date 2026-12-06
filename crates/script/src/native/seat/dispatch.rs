//! Walk release reservation, delivery and dispatch into the isolate on the seat.

use super::*;

impl<R> GameplaySeat<R> {
    pub(super) fn reserve_release(
        &mut self,
        release: api::script_contract::Release,
    ) -> Result<bool, SeatError> {
        use api::script_contract::Release;
        match release {
            Release::AbortWalk(id) => {
                if let Some(slot) = self
                    .walk_releases
                    .iter_mut()
                    .flatten()
                    .find(|slot| slot.id == id)
                {
                    if slot.state == WalkReleaseState::Queued {
                        return Ok(false);
                    }
                    slot.state = WalkReleaseState::Queued;
                    return Ok(true);
                }
                let Some(slot) = self.walk_releases.iter_mut().find(|slot| slot.is_none()) else {
                    return Err(SeatError::Capacity);
                };
                *slot = Some(WalkReleaseSlot {
                    id,
                    state: WalkReleaseState::Queued,
                });
            }
            Release::GatherStop if self.gather_release => return Ok(false),
            Release::GatherStop => self.gather_release = true,
            Release::CombatStop if self.combat_release => return Ok(false),
            Release::CombatStop => self.combat_release = true,
        }
        Ok(true)
    }

    pub(super) fn release_delivered(&mut self, release: api::script_contract::Release) {
        use api::script_contract::Release;
        match release {
            Release::AbortWalk(id) => {
                if let Some(slot) = self
                    .walk_releases
                    .iter_mut()
                    .find(|slot| matches!(slot, Some(armed) if armed.id == id))
                {
                    *slot = None;
                }
            }
            Release::GatherStop => self.gather_release = false,
            Release::CombatStop => self.combat_release = false,
        }
    }

    /// Non-reserved rows that may join the queue without the next `take`
    /// clearing any queued row. Zero while held, or while a taken batch has
    /// not dispatched.
    pub fn take_room(&self) -> usize {
        if self.held || !self.in_flight.is_empty() {
            return 0;
        }
        MAX_ENCODED_GAMEPLAY.saturating_sub(
            self.queued
                .iter()
                .filter(|row| row.release.is_none() && !row.reserved_policy)
                .count(),
        )
    }

    /// Encoder priority: all reserved releases first, then at most 141 other
    /// rows in original push order. A prior batch must dispatch before Take.
    pub fn take(&mut self) {
        if self.held || !self.in_flight.is_empty() {
            return;
        }
        let mut index = 0;
        while index < self.queued.len() {
            if self.queued[index].release.is_some() || self.queued[index].reserved_policy {
                self.in_flight
                    .push(self.queued.remove(index).expect("reserved row at index"));
            } else {
                index += 1;
            }
        }
        let mut moved = 0;
        while moved < MAX_ENCODED_GAMEPLAY && !self.queued.is_empty() {
            if let Some(id) = self.queued[0].walk {
                if !self.reserve_walk(id) {
                    break;
                }
            }
            self.in_flight
                .push(self.queued.pop_front().expect("front row"));
            moved += 1;
        }
        if moved == MAX_ENCODED_GAMEPLAY {
            self.dropped += self.queued.len() as u64;
            self.queued.clear();
        }
    }

    /// Dispatch into a caller-owned reusable output; host-issued actions do
    /// not enter this method. Revocation already marked pinned leases in both
    /// custody locations, so terminal retirement cannot re-root accepted work.
    pub fn dispatch_into(&mut self, output: &mut Vec<R>) {
        if self.held {
            return;
        }
        let foreground = self.foreground();
        let mut releases = [None; 18];
        let mut release_count = 0;
        for row in self.in_flight.drain(..) {
            let decision = dispatch_disposition(DispatchFacts {
                class: row.class,
                captured_session: row.authority.as_ref().and_then(CapturedAuthority::session),
                foreground,
                witness: row.witness,
                proof: row.proof,
                boundary: row.boundary,
                guardian_held: false,
            });
            if decision == DispatchDisposition::Dispatch {
                if let Some(id) = row.walk {
                    self.walk_releases
                        .iter_mut()
                        .flatten()
                        .find(|slot| slot.id == id)
                        .expect("walk release reserved before dispatch")
                        .state = WalkReleaseState::Armed;
                }
                if let Some(release) = row.release {
                    releases[release_count] = Some(release);
                    release_count += 1;
                }
                output.push(row.payload);
            } else {
                self.dropped += 1;
                if let Some(id) = row.walk {
                    if let Some(slot) = self.walk_releases.iter_mut().find(|slot| {
                        matches!(slot, Some(reserved) if reserved.id == id && reserved.state == WalkReleaseState::Reserved)
                    }) {
                        *slot = None;
                    }
                }
                if let Some(release) = row.release {
                    releases[release_count] = Some(release);
                    release_count += 1;
                }
            }
        }
        for release in releases.into_iter().flatten() {
            self.release_delivered(release);
        }
    }

    pub fn hold(&mut self, held: bool) {
        if held && !self.held {
            self.drop_gameplay();
        }
        self.held = held;
    }

    pub(super) fn drop_gameplay(&mut self) {
        let before = self.queued.len() + self.in_flight.len();
        self.queued
            .retain(|row| row.class != EmissionClass::Gameplay);
        self.in_flight
            .retain(|row| row.class != EmissionClass::Gameplay);
        for slot in &mut self.walk_releases {
            if slot.is_some_and(|reserved| reserved.state == WalkReleaseState::Reserved) {
                *slot = None;
            }
        }
        self.dropped += (before - self.queued.len() - self.in_flight.len()) as u64;
    }

    pub fn held_tick(&mut self) {
        if self.held {
            return;
        }
        self.dropped += (self.queued.len() + self.in_flight.len()) as u64;
        self.queued.clear();
        self.in_flight.clear();
        self.walk_releases.fill(None);
        self.gather_release = false;
        self.combat_release = false;
    }

    /// A held tick of a frame that the host holds for a scene load, the
    /// welcome modal or a watchdog recovery. Operator decision 2026-10-16
    /// amends the held-tick row of `28-seat-sg.md:64`: as [`Self::held_tick`],
    /// but queued and taken release rows (`AbortWalk`, `GatherStop`,
    /// `CombatStop`) keep their custody and reservation, and the newest
    /// run-policy row stays, and they dispatch after the hold. A release row
    /// holds its reserved slot (`reserve_release`), so at most
    /// `MAX_WALK_RELEASES` walk aborts, one `GatherStop` and one `CombatStop`
    /// stay. `push_policy` keeps one queued policy row, and a taken one is
    /// older, so only the queued one stays when there are both.
    pub fn held_tick_keeping_releases(&mut self) {
        use api::script_contract::Release;
        if self.held {
            return;
        }
        let before = self.queued.len() + self.in_flight.len();
        self.queued
            .retain(|row| row.release.is_some() || row.reserved_policy);
        let queued_policy = self.queued.iter().any(|row| row.reserved_policy);
        self.in_flight
            .retain(|row| row.release.is_some() || (row.reserved_policy && !queued_policy));
        self.dropped += (before - self.queued.len() - self.in_flight.len()) as u64;
        let (queued, in_flight) = (&self.queued, &self.in_flight);
        for slot in &mut self.walk_releases {
            let held = matches!(slot, Some(reserved) if reserved.state == WalkReleaseState::Queued
                && held_release(queued, in_flight, Release::AbortWalk(reserved.id)));
            if !held {
                *slot = None;
            }
        }
        self.gather_release = held_release(queued, in_flight, Release::GatherStop);
        self.combat_release = held_release(queued, in_flight, Release::CombatStop);
    }

    /// Drop the queued or taken run-policy row and count it. The slot keeps
    /// a newer policy update for after a held tick, so the older row in the
    /// seat must not reach the host after it.
    pub fn discard_policy(&mut self) {
        let before = self.queued.len() + self.in_flight.len();
        self.queued.retain(|row| !row.reserved_policy);
        self.in_flight.retain(|row| !row.reserved_policy);
        self.dropped += (before - self.queued.len() - self.in_flight.len()) as u64;
    }
}

/// Whether a queued or in-flight row still carries `release`.
fn held_release<R>(
    queued: &VecDeque<SeatRow<R>>,
    in_flight: &[SeatRow<R>],
    release: api::script_contract::Release,
) -> bool {
    queued
        .iter()
        .chain(in_flight)
        .any(|row| row.release == Some(release))
}
