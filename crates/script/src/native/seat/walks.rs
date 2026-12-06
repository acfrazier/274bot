//! Walk reservation, discard and terminal retirement on the seat.

use super::*;

impl<R> GameplaySeat<R> {
    /// Reserve encoder custody before the corresponding physical walk drive
    /// is offered to the host. A full bank of undelivered releases paces the
    /// next drive rather than evicting an earlier release.
    pub fn reserve_walk(&mut self, id: RequestId) -> bool {
        if self.held || self.stopped {
            return false;
        }
        if self
            .walk_releases
            .iter()
            .flatten()
            .any(|slot| slot.id == id)
        {
            return true;
        }
        let Some(slot) = self.walk_releases.iter_mut().find(|slot| slot.is_none()) else {
            return false;
        };
        *slot = Some(WalkReleaseSlot {
            id,
            state: WalkReleaseState::Reserved,
        });
        true
    }

    /// A filtered row never armed its drive. Keep an already-queued release,
    /// but free an otherwise unused physical reservation for a later walk.
    pub(crate) fn discard_unarmed_walk(&mut self, id: RequestId) {
        if let Some(slot) = self.walk_releases.iter_mut().find(|slot| {
            slot.is_some_and(|reserved| {
                reserved.id == id && reserved.state == WalkReleaseState::Reserved
            })
        }) {
            *slot = None;
        }
    }

    pub fn can_reserve_walk(&self, id: RequestId) -> bool {
        self.walk_releases.iter().any(|slot| match slot {
            None => true,
            Some(armed) => armed.id == id,
        })
    }

    /// A host-fenced compatibility handover owns a dispatched physical walk,
    /// which need not have a native forest entry. Queued aborts are not live.
    pub(crate) fn has_armed_walk(&self, id: RequestId) -> bool {
        self.walk_releases
            .iter()
            .flatten()
            .any(|slot| slot.id == id && slot.state == WalkReleaseState::Armed)
    }

    /// Retire an armed physical walk after its matching host terminal. A
    /// queued AbortWalk keeps custody until that release is delivered.
    pub fn walk_terminal(&mut self, id: RequestId) {
        if let Some(slot) = self.walk_releases.iter_mut().find(|slot| {
            slot.is_some_and(|reserved| {
                reserved.id == id && reserved.state == WalkReleaseState::Armed
            })
        }) {
            *slot = None;
        }
    }

    /// A native action may settle by its own arrival observation before the
    /// nav follower publishes a terminal. Once its owner no longer grants
    /// that walk, no release is owed. A queued AbortWalk remains untouched.
    pub(crate) fn retire_inactive_native_walks(&mut self, active: Option<RequestId>) {
        for slot in &mut self.walk_releases {
            if slot.is_some_and(|reserved| {
                reserved.state == WalkReleaseState::Armed
                    && reserved.id.get() > RequestId::HOST_FIRST
                    && reserved.id.get() < (1 << 63)
                    && Some(reserved.id) != active
            }) {
                *slot = None;
            }
        }
    }

    pub fn foreground(&self) -> Option<RequestId> {
        self.live
            .iter()
            .find_map(|entry| match entry.kind.policy().class() {
                RequestClass::Session(family) if family.foreground() == Some(true) => {
                    Some(entry.id)
                }
                _ => None,
            })
    }

}
