//! Owned session steps and exact post-state deltas, without a state copy.

use super::cursor::{growing_vec_bytes, vec_bytes};
use super::BankStep;
use crate::world_state::WorldState;

/// Owned session steps and exact post-state deltas, without a state copy.
#[derive(Debug)]
pub struct BankFetchPlan {
    pub(super) steps: Vec<BankStep>,
    pub(super) withdrawals: Vec<(i32, i32)>,
    pub(super) wear: Vec<i32>,
    pub(super) withdraw_at: usize,
    pub(super) wear_at: usize,
}

impl BankFetchPlan {
    /// Retained heap while the plan waits for its pre-bank stand route.
    /// The transferred buffers do not grow during state application.
    pub fn heap_bound(missing_reqs: usize) -> Option<usize> {
        Self::steps_heap_bound(missing_reqs)?
            .checked_add(growing_vec_bytes::<(i32, i32)>(missing_reqs)?)?
            .checked_add(growing_vec_bytes::<i32>(missing_reqs)?)
    }

    /// Step capacity shared by cursor and plan bounds without copying storage.
    pub(super) fn steps_heap_bound(missing_reqs: usize) -> Option<usize> {
        if missing_reqs == 0 {
            return Some(0);
        }
        let steps = missing_reqs.checked_mul(3)?.checked_add(3)?;
        growing_vec_bytes::<BankStep>(steps)
    }

    pub fn steps(&self) -> &[BankStep] {
        &self.steps
    }

    /// Exact heap allocation transferred by `into_steps`, excluding deltas.
    pub fn steps_retained_bytes(&self) -> usize {
        vec_bytes(&self.steps)
    }

    /// Heap bytes in steps and unapplied deltas, excluding the owned state.
    pub fn retained_bytes(&self) -> usize {
        self.steps_retained_bytes()
            .saturating_add(vec_bytes(&self.withdrawals))
            .saturating_add(vec_bytes(&self.wear))
    }

    /// Apply at most one withdrawal or wear move to the owned pre-state.
    /// Returns `true` once all deltas have been applied; later calls do nothing.
    pub fn apply_next(&mut self, state: &mut WorldState) -> bool {
        if let Some(&(id, count)) = self.withdrawals.get(self.withdraw_at) {
            let held = state.inv.entry(id).or_insert(0);
            *held = held.saturating_add(count);
            self.withdraw_at += 1;
        } else if let Some(&id) = self.wear.get(self.wear_at) {
            state.worn.insert(id);
            let exhausted = if let Some(held) = state.inv.get_mut(&id) {
                *held -= 1;
                *held <= 0
            } else {
                false
            };
            if exhausted {
                state.inv.remove(&id);
            }
            self.wear_at += 1;
        }
        self.withdraw_at == self.withdrawals.len() && self.wear_at == self.wear.len()
    }

    pub fn into_steps(self) -> Vec<BankStep> {
        self.steps
    }
}
