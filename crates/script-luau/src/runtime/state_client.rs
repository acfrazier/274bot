use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};

use script::acquire::seat::AcquireSeatArgs;
use script::api_combat::CombatSessionRequest;
use script::bank::request::BankSeatArgs;
use script::gatherer::GathererSettings;
use script::interact::InteractReq;
use script::native::request::NativeKind;
use script::native::seat_rows::SeatStartArgs;
use script::native::SettingsBag;
use script::native_shop::ShopSeatArgs;
use script::surface::client::SeatClient;
use script::surface::{ScriptStopReceipt, TickOutcome};

use crate::bindings::convert::Refusal;
use crate::bindings::Frame;

use super::constants::{LATCH_EMPTY, LATCH_SELF_STOP, MAX_TICK_OUTCOMES, PHASE_PAINT, PHASE_TICK};
use super::state::RunState;
use super::support::lock;

impl RunState {
    pub(super) fn client_lock(&self) -> mlua::Result<MutexGuard<'_, SeatClient>> {
        match self.client.lock() {
            Ok(client) => Ok(client),
            Err(poisoned) => {
                self.internal_failure();
                Ok(poisoned.into_inner())
            }
        }
    }

    pub(super) fn write_self_stop(&self, reason: String) {
        if self
            .latch
            .compare_exchange(
                LATCH_EMPTY,
                LATCH_SELF_STOP,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
        {
            *lock(&self.stop_receipt) = Some(ScriptStopReceipt {
                tick: self.current_tick.load(Ordering::Relaxed),
                reason,
                failure: None,
            });
        }
    }

    fn push_log(&self, line: String) -> Result<(), &'static str> {
        lock(&self.logs).push(line)
    }

    /// `api.log` and `print`.
    pub(crate) fn log_line(&self, line: String) -> Result<(), Refusal> {
        self.push_log(line).map_err(Refusal::Run)
    }

    /// `api.stop`: write the self-stop latch. The call then ends its entry
    /// with an error, so no later statement of the entry runs.
    pub(crate) fn request_self_stop(&self, reason: String) -> Result<(), Refusal> {
        if !matches!(self.phase(), PHASE_TICK | PHASE_PAINT) {
            return Err(Refusal::Run("is only available during tick or paint"));
        }
        self.write_self_stop(reason);
        Err(Refusal::Run("Luau script stopped itself"))
    }

    /// `api.wait`: the seat client owes the next unheld game tick.
    pub(crate) fn await_next_tick(&self) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        self.client_lock()?.await_next_tick()?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// One value of the posted settings bag.
    pub(crate) fn setting(&self, key: &str) -> Option<serde_json::Value> {
        lock(&self.settings).get(key).cloned()
    }

    /// `api.walk.*`: queue one walk row through the seat client with the
    /// route generation and the movement intent of the lent frame. The slot
    /// admits it through its seat, as for a JS v2 walk op.
    pub(crate) fn await_walk(
        &self,
        request: InteractReq,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let frame = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.queue_walk(
            request,
            frame.native.walk_outcome_generation,
            frame.input,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts a typed bank operation through the native seat.
    pub(crate) fn await_bank(
        &self,
        args: BankSeatArgs,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        args.validate(NativeKind::BankPlan)
            .map_err(|_| Refusal::Run("native bank request is invalid"))?;
        self.client_lock()?
            .start_awaited(NativeKind::BankPlan, SeatStartArgs::Bank(args), None)?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Queues one typed entity interaction through the native seat.
    pub(crate) fn queue_interaction(
        &self,
        request: InteractReq,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.queue_interaction(request)?;
        Ok(())
    }

    /// Starts one keeper purchase through the native shop seat.
    pub(crate) fn await_shop(
        &self,
        args: ShopSeatArgs,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?
            .start_awaited(NativeKind::Shop, SeatStartArgs::Shop(args), None)?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one host-generic item acquisition (or dry-run plan check) through the native seat.
    pub(crate) fn await_acquire(
        &self,
        args: AcquireSeatArgs,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.start_awaited(
            NativeKind::Acquire,
            SeatStartArgs::Acquire(args),
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one native combat session fight through the native seat.
    pub(crate) fn await_combat(
        &self,
        request: CombatSessionRequest,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        request
            .check()
            .map_err(|error| Refusal::Detail(error.to_string()))?;
        self.client_lock()?.start_awaited(
            NativeKind::Combat,
            SeatStartArgs::Combat(request),
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one host-owned neural combat session through the combat seat.
    #[cfg(feature = "neural-combat")]
    pub(crate) fn await_neural(
        &self,
        config: script::neural_combat::NeuralCombatConfig,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        let id = self.client_lock()?.start_awaited(
            NativeKind::Combat,
            SeatStartArgs::Neural(config),
            None,
        )?;
        self.neural_wait.store(id.get(), Ordering::Relaxed);
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one native Gatherer session through the native seat.
    pub(crate) fn await_gather(
        &self,
        settings: SettingsBag,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        GathererSettings::from_bag(&settings)
            .map_err(|error| Refusal::Detail(script::api_gather::settings_refusal(error)))?;
        self.client_lock()?.start_awaited(
            NativeKind::Gather,
            SeatStartArgs::Gather(settings),
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one owned quest progress read through the native seat.
    pub(crate) fn await_quest_progress(
        &self,
        name: String,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.start_awaited(
            NativeKind::QuestProgress,
            SeatStartArgs::QuestProgress {
                name,
                journal_only: false,
            },
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub(super) fn drain_logs(&self) -> Vec<String> {
        lock(&self.logs).drain()
    }

    pub(super) fn push_outcome(&self, outcome: TickOutcome) {
        let mut outcomes = lock(&self.outcomes);
        if outcomes.len() == MAX_TICK_OUTCOMES {
            outcomes.pop_front();
        }
        outcomes.push_back(outcome);
    }

    pub(super) fn drain_outcomes(&self) -> Vec<TickOutcome> {
        lock(&self.outcomes).drain(..).collect()
    }

    pub(super) fn set_settings(&self, settings: &SettingsBag) {
        *lock(&self.settings) = Arc::new(settings.clone());
    }

    #[cfg(feature = "test-hooks")]
    pub(super) fn advance_test_clock(&self, nanos: u64) {
        let _ = self.test_clocks.elapsed_ns.try_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            |current| Some(current.saturating_add(nanos)),
        );
    }
}
