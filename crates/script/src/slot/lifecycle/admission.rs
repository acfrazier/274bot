//! Surface execution identity: admission, Start identity and the owner
//! Loading/Load pair that compiles a card only after its guards are released.

use super::*;

impl SlotScript {
    pub(in crate::slot) fn surface_subject(&self) -> Option<SlotExecutionRef> {
        self.surface_subject_generation
            .map(|runtime_generation| SlotExecutionRef {
                slot_incarnation: self.incarnation,
                runtime_generation: runtime_generation.get(),
                start_serial: self.surface_start_serial,
            })
    }

    /// Read the next per-slot execution serial without admitting an execution.
    pub(crate) fn next_execution_start_serial(&self) -> Result<u64, StartLoadError> {
        self.surface_start_serial
            .checked_add(1)
            .ok_or_else(|| StartLoadError::RuntimeLoad("execution Start serial exhausted".into()))
    }

    /// Read the next surface Start identity. This creates neither ownership nor a VM.
    pub fn next_surface_start_identity(&self) -> Result<SurfaceStartIdentity, StartLoadError> {
        Ok(SurfaceStartIdentity {
            slot_incarnation: self.incarnation,
            run_key: self
                .runtime_generation
                .checked_add(1)
                .ok_or_else(|| StartLoadError::RuntimeLoad("run generation exhausted".into()))?,
            start_serial: self.next_execution_start_serial()?,
        })
    }

    pub(in crate::slot) fn record_surface_admission(
        &mut self,
        identity: SurfaceStartIdentity,
    ) -> SlotExecutionRef {
        self.record_execution_admission(identity.run_key, identity.start_serial)
    }

    pub(crate) fn record_execution_admission(
        &mut self,
        runtime_generation: u64,
        start_serial: u64,
    ) -> SlotExecutionRef {
        let subject = SlotExecutionRef {
            slot_incarnation: self.incarnation,
            runtime_generation,
            start_serial,
        };
        self.surface_start_serial = start_serial;
        self.surface_subject_generation = NonZeroU64::new(subject.runtime_generation);
        self.surface_terminal = None;
        subject
    }

    /// Admit one owner Start without invoking its factory.
    pub fn admit_surface_loading(
        &mut self,
        start: SurfaceStart,
        identity: SurfaceStartIdentity,
    ) -> Result<AdmittedSurfaceStart, StartLoadError> {
        if self.state != RunState::Idle
            || self.has_instance()
            || self.preparing.is_some()
            || self
                .pending_start
                .as_ref()
                .is_some_and(|pending| pending.compiled.is_some())
            || identity != self.next_surface_start_identity()?
        {
            return Err(StartLoadError::Refused(
                "surface Loading did not match the Idle slot frontier".into(),
            ));
        }
        let subject = self.record_surface_admission(identity);
        self.reset_for_fresh_start();
        self.setup_generation_base = Some(self.runtime_generation);
        self.runtime_generation = identity.run_key;
        self.last_settings_fp = start.settings_bag.as_deref().map(settings_fp);
        self.surface_start = Some(start);
        self.state = RunState::Starting;
        self.begin_start_outcome();
        Ok(AdmittedSurfaceStart(subject))
    }

    /// Compile and Load only after the caller released the admission guards.
    pub fn load_admitted_surface(
        &mut self,
        token: AdmittedSurfaceStart,
    ) -> Result<(), StartLoadError> {
        if self.state != RunState::Starting
            || self.surface.is_some()
            || self.surface_subject() != Some(token.0)
        {
            return Err(StartLoadError::Refused(
                "surface Load no longer owns the admitted execution".into(),
            ));
        }
        let start = self
            .surface_start
            .take()
            .ok_or_else(|| StartLoadError::Refused("surface Load has no retained Start".into()))?;
        let extension_card = start.card.extension_dock().map(|_| Arc::clone(&start.card));
        if let Err(error) = self.spawn_surface(start, false) {
            if let Some(end) = extension_card
                .as_deref()
                .and_then(crate::surface::SurfaceCard::extension_dock)
                .and_then(|dock| dock.end())
            {
                self.surface_terminal.get_or_insert_default().extension_end = Some(end);
            }
            self.fail_setup(error.to_string());
            return Err(error);
        }
        self.observe_surface_lifecycle();
        if let Some(StartOutcome::Failed(reason)) = &self.start_outcome {
            return Err(StartLoadError::RuntimeLoad(reason.clone()));
        }
        Ok(())
    }

    /// Read the owner and the terminal frontier together under the slot lock.
    pub fn surface_execution_observation(&self) -> SlotExecutionObservation {
        let terminal = self.surface_terminal.as_deref();
        SlotExecutionObservation {
            state: self.state,
            slot_incarnation: self.incarnation,
            start_serial: self.surface_start_serial,
            runtime_generation: self.runtime_generation,
            execution: self.surface_subject(),
            retirement_ticket: terminal.and_then(|record| record.ticket),
            extension_end: terminal.and_then(|record| record.extension_end.clone()),
        }
    }
}
