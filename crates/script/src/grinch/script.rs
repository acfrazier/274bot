//! The Grinch's `Script` surface: ticking, configuration, interrupts and stop.

use super::*;
use crate::native::{
    ConfigError, Interrupt, NativeTick, PreparedConfig, Script, ScriptFailure, ScriptFlow,
    SettingsApply, StopReason,
};
use api::WorldTile;
use std::sync::Arc;

impl Script for Grinch {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if matches!(self.phase, Phase::Stopped) {
            return self.failure.clone().map_or(Ok(ScriptFlow::Complete), Err);
        }
        self.adopt_run(tick)?;
        if self.paused || self.held || !tick.cx.eligible {
            return self.idle_tick(tick);
        }
        if self.death.observe(tick.cx.snapshot()) {
            let failure = self.fail(
                "death",
                "Grinch stops on death; Start again to capture a new anchor",
            );
            self.publish(tick);
            return Err(failure);
        }
        let Some(watch) = Watch::observe(tick.cx.snapshot()) else {
            return self.idle_tick(tick);
        };
        if self.anchor.is_none() {
            self.anchor = Some(watch.here);
        }
        if self.modal_blocks_scan(tick) {
            return self.idle_tick(tick);
        }
        let result = self.drive(tick, watch);
        self.publish(tick);
        result.map(|()| ScriptFlow::Continue)
    }

    fn configure(&mut self, next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        if next.card() != CARD.id || next.get::<Arc<Prepared>>().is_none() {
            return Err(ConfigError::new(
                "",
                "config-identity",
                "not a prepared Grinch card",
            ));
        }
        Ok(SettingsApply::RestartRequired)
    }

    fn interrupt(&mut self, event: Interrupt) {
        match event {
            Interrupt::Pause => self.paused = true,
            Interrupt::Resume => self.paused = false,
            Interrupt::Hold(held) => self.held = held,
            Interrupt::SessionEnded | Interrupt::SessionReady => {}
        }
        if !matches!(self.phase, Phase::Stopped) {
            self.invalidate();
        }
    }

    fn on_stop(&mut self, _reason: StopReason) {
        self.cancel_wrapped_actions();
        self.phase = Phase::Stopped;
        self.clear_target();
    }

    fn waits_for_evidence(&self) -> bool {
        matches!(self.phase, Phase::Idle(..))
    }

    fn recovery_anchor(&self) -> Option<WorldTile> {
        (!matches!(
            self.phase,
            Phase::Take { .. } | Phase::Bank(_) | Phase::Return(Some(_)) | Phase::Stopped
        ))
        .then_some(self.anchor)
        .flatten()
    }
}
