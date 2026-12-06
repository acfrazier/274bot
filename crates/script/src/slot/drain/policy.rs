//! Run-policy output state: the compatibility replacement, the held policy,
//! and the published effective policy across runtime generations.

use super::*;

impl SlotScript {
    fn run_policy_output_mut(&mut self) -> &mut RunPolicyOutput {
        let generation = self.runtime_generation;
        self.run_policy_output.get_or_insert_with(|| {
            Box::new(RunPolicyOutput {
                runtime_generation: generation,
                ..RunPolicyOutput::default()
            })
        })
    }

    pub(super) fn take_held_policy(
        &mut self,
    ) -> Option<Option<api::run_policy::RunPolicyOverride>> {
        self.run_policy_output
            .as_mut()
            .and_then(|state| state.held_policy.take())
    }

    pub(super) fn store_held_policy(&mut self, policy: Option<api::run_policy::RunPolicyOverride>) {
        self.run_policy_output_mut().held_policy = Some(policy);
    }

    pub(in crate::slot) fn clear_held_policy(&mut self) {
        if let Some(state) = self.run_policy_output.as_mut() {
            state.held_policy = None;
        }
    }

    pub(super) fn update_run_policy_output(
        &mut self,
        compatibility_update: Option<Option<api::run_policy::RunPolicyOverride>>,
        native: Option<api::run_policy::RunPolicyOverride>,
    ) -> Option<Option<api::run_policy::RunPolicyOverride>> {
        let generation = self.runtime_generation;
        let generation_changed = self
            .run_policy_output
            .as_ref()
            .is_some_and(|state| state.runtime_generation != generation);
        let previous_published = self
            .run_policy_output
            .as_ref()
            .is_some_and(|state| state.published.is_some());
        if self.run_policy_output.is_none() && compatibility_update.is_none() && native.is_none() {
            return None;
        }
        let state = self.run_policy_output_mut();
        if state.runtime_generation != generation {
            state.runtime_generation = generation;
            state.compatibility = None;
            state.published = None;
        }
        if let Some(update) = compatibility_update {
            state.compatibility = update;
        }
        let effective = crate::native::run_policy::effective_policy(state.compatibility, native);
        if compatibility_update.is_some() {
            state.published = Some(effective);
            return Some(effective);
        }
        if native.is_some() && state.published != Some(effective) {
            state.published = Some(effective);
            return Some(effective);
        }
        if state.published.is_some() && state.published != Some(effective) {
            state.published = Some(effective);
            return Some(effective);
        }
        if generation_changed && previous_published {
            state.published = Some(None);
            return Some(None);
        }
        None
    }
}
