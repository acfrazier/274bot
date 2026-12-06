use super::*;

impl CatalogPreparationSnapshot {
    pub const fn input_bytes(&self) -> usize {
        self.input_bytes
    }

    pub const fn scratch_bytes(&self) -> usize {
        self.scratch_bytes
    }

    pub const fn result_bytes(&self) -> usize {
        self.result_bytes
    }

    pub(super) fn source_limit(&self) -> usize {
        self.source_limit_bytes
    }

    /// Build a catalogue diff incrementally on the shared WorkAdmission
    /// worker. The returned closure owns only bounded preparation state.
    pub fn cooperative_diff(
        self: std::sync::Arc<Self>,
    ) -> impl FnMut(
        &mut api::selected::FamilyPreparation,
    ) -> script::preparation::CooperativePreparationStep<
        Result<CatalogDiff, CatalogWorkerError>,
    > + Send
           + 'static {
        let mut work = CatalogDiffWork::default();
        move |_| match work.step(&self) {
            Ok(Some((diff, _usage))) => script::preparation::CooperativePreparationStep::Complete {
                output: Ok(diff),
                completed: work.completed,
                total: None,
            },
            Ok(None) => script::preparation::CooperativePreparationStep::Continue {
                completed: work.completed,
                total: None,
            },
            Err(error) => script::preparation::CooperativePreparationStep::Complete {
                output: Err(error),
                completed: work.completed,
                total: None,
            },
        }
    }

    /// Build a full catalogue preparation incrementally on WorkAdmission.
    pub fn cooperative_prepare(
        self: std::sync::Arc<Self>,
    ) -> impl FnMut(
        &mut api::selected::FamilyPreparation,
    ) -> script::preparation::CooperativePreparationStep<
        Result<CatalogPreparationResult, CatalogWorkerError>,
    > + Send
           + 'static {
        let mut work = CatalogPreparationWork::default();
        move |_| match work.step(&self) {
            Ok(Some(result)) => script::preparation::CooperativePreparationStep::Complete {
                output: Ok(result),
                completed: work.completed,
                total: None,
            },
            Ok(None) => script::preparation::CooperativePreparationStep::Continue {
                completed: work.completed,
                total: None,
            },
            Err(error) => script::preparation::CooperativePreparationStep::Complete {
                output: Err(error),
                completed: work.completed,
                total: None,
            },
        }
    }
}
