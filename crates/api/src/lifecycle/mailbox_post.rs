//! The intent mailbox post side: reducing posted rows and observed facts.

use super::facts::{LifecycleFact, LoginHold, LoginRefusal, MailboxError, PostReceipt};
use super::intent::{
    Intent, IntentCommand, IntentGeneration, LoginIntent, LoginLatch, WorldChoice,
};
use super::IntentMailbox;

impl IntentMailbox {
    /// Post one row. Session-side script rows (`StartScript`, `PauseScript`,
    /// `ResumeScript`, `StopScript`, `WatchdogRestart`) change no login
    /// intent: they are routed to the run owner and only acknowledged here.
    /// Once the lifetime is closed only another Remove or ProcessShutdown is
    /// accepted (and changes nothing); every other row is refused.
    pub fn post(&mut self, intent: Intent) -> Result<PostReceipt, MailboxError> {
        let before = self.cancellation;
        if self.closed {
            return self.post_closed(intent, before);
        }
        match intent {
            Intent::Login | Intent::AutoLogin(_) => self.post_login_row(intent)?,
            Intent::Logout | Intent::HoldLoggedOut | Intent::WithdrawLogin => {
                self.post_logout_row(intent)?
            }
            Intent::RelogNow | Intent::WorldPreference(_) | Intent::SwitchWorld(_) => {
                self.post_turnover_row(intent)?
            }
            Intent::MemoryMode(_)
            | Intent::ScriptNeedsSession(_)
            | Intent::LoginIdentityChanged
            | Intent::StartScript
            | Intent::PauseScript
            | Intent::ResumeScript
            | Intent::StopScript
            | Intent::WatchdogRestart => self.post_state_row(intent)?,
            Intent::RemoveSlot | Intent::ProcessShutdown => self.post_teardown()?,
        }
        Ok(self.receipt(before))
    }

    /// Reduce a lifecycle fact. Session facts are recorded for a closed
    /// lifetime too (its teardown reads them); guard and world facts no
    /// longer change a closed lifetime.
    pub fn observe(&mut self, fact: LifecycleFact) -> Result<PostReceipt, MailboxError> {
        let before = self.cancellation;
        match fact {
            LifecycleFact::LoginSucceeded => {
                self.invalidate_attempt()?;
                self.session_online = true;
                self.reconnect = true;
            }
            LifecycleFact::SessionExited { clean, resumable } => {
                let was_online = std::mem::replace(&mut self.session_online, false);
                self.last_exit_clean = clean;
                self.reconnect = resumable;
                if was_online {
                    self.logout = None;
                }
                if std::mem::replace(&mut self.turnover, false) {
                    self.login = LoginIntent::Once;
                }
            }
            LifecycleFact::RepeatGuardTripped {
                count,
                window_seconds,
            } => {
                self.latch_repeat_guard(count, window_seconds)?;
            }
            LifecycleFact::WorldPreferenceFailed => {
                self.hold_world_preference()?;
            }
            LifecycleFact::ServerLoginRefused {
                command,
                world_generation,
                refusal,
            } => {
                self.hold_server_refusal(command, world_generation, refusal)?;
            }
        }
        Ok(self.receipt(before))
    }

    fn post_login_row(&mut self, intent: Intent) -> Result<(), MailboxError> {
        match intent {
            Intent::Login => {
                self.command(false)?;
                self.arm_login();
            }
            Intent::AutoLogin(enabled) => {
                let withdraws = !enabled && self.login == LoginIntent::Auto;
                self.command(withdraws)?;
                self.auto_login = enabled;
                if matches!(self.error_hold, Some(LoginHold::WorldPreference)) {
                    self.error_hold = None;
                }
                if enabled {
                    self.rederive_auto_want();
                } else if withdraws {
                    self.login = LoginIntent::Withdrawn;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn post_logout_row(&mut self, intent: Intent) -> Result<(), MailboxError> {
        match intent {
            Intent::Logout => {
                self.command(true)?;
                self.latch = Some(LoginLatch::OperatorLogout);
                self.want_logout();
                self.turnover = false;
                self.login = LoginIntent::Withdrawn;
                if !self.session_online {
                    self.work_reset_pending = true;
                }
            }
            Intent::HoldLoggedOut => {
                self.command(true)?;
                self.latch = Some(LoginLatch::PersistedLogout);
                self.login = LoginIntent::Withdrawn;
                self.logout = None;
                self.turnover = false;
            }
            Intent::WithdrawLogin => {
                self.command(true)?;
                self.login = LoginIntent::Withdrawn;
                self.turnover = false;
            }
            _ => {}
        }
        Ok(())
    }

    fn post_turnover_row(&mut self, intent: Intent) -> Result<(), MailboxError> {
        match intent {
            Intent::RelogNow => {
                self.command(false)?;
                self.begin_turnover();
            }
            Intent::WorldPreference(world) => {
                if self.world != world {
                    let world_generation = self.next_world_generation()?;
                    if matches!(self.error_hold, Some(LoginHold::WorldPreference)) {
                        self.command(false)?;
                    }
                    self.world = world;
                    self.world_generation = world_generation;
                    if matches!(self.error_hold, Some(LoginHold::WorldPreference)) {
                        self.error_hold = None;
                        self.rederive_auto_want();
                    }
                }
            }
            Intent::SwitchWorld(world) => {
                let world_generation = self.next_world_generation()?;
                self.command(true)?;
                self.world = WorldChoice::World(world);
                self.world_generation = world_generation;
                self.begin_turnover();
            }
            _ => {}
        }
        Ok(())
    }

    fn post_state_row(&mut self, intent: Intent) -> Result<(), MailboxError> {
        match intent {
            Intent::MemoryMode(mode) => {
                self.memory = Some(mode);
            }
            Intent::ScriptNeedsSession(needs) => {
                if needs != self.script_needs_session {
                    if !needs {
                        self.invalidate_attempt()?;
                    }
                    self.script_needs_session = needs;
                }
            }
            Intent::LoginIdentityChanged => {
                self.command(true)?;
            }
            Intent::StartScript
            | Intent::PauseScript
            | Intent::ResumeScript
            | Intent::StopScript
            | Intent::WatchdogRestart => {
                self.command(false)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn post_closed(
        &mut self,
        intent: Intent,
        before: IntentGeneration,
    ) -> Result<PostReceipt, MailboxError> {
        match intent {
            Intent::RemoveSlot | Intent::ProcessShutdown => Ok(self.receipt(before)),
            _ => Err(MailboxError::Closed),
        }
    }

    fn post_teardown(&mut self) -> Result<(), MailboxError> {
        self.command(true)?;
        self.closed = true;
        self.login = LoginIntent::Withdrawn;
        self.script_needs_session = false;
        self.turnover = false;
        if self.session_online {
            self.want_logout();
        } else {
            self.logout = None;
        }
        Ok(())
    }

    fn latch_repeat_guard(&mut self, count: u8, window_seconds: u64) -> Result<(), MailboxError> {
        if !self.closed && self.latch.is_none() && self.logout.is_none() && !self.turnover {
            self.command(true)?;
            self.latch = Some(LoginLatch::RepeatGuard {
                count,
                window_seconds,
            });
            self.login = LoginIntent::Withdrawn;
        }
        Ok(())
    }

    fn hold_world_preference(&mut self) -> Result<(), MailboxError> {
        if !self.closed {
            self.command(true)?;
            self.login = LoginIntent::Withdrawn;
            self.error_hold = Some(LoginHold::WorldPreference);
            self.turnover = false;
        }
        Ok(())
    }

    fn hold_server_refusal(
        &mut self,
        command: IntentCommand,
        world_generation: u64,
        refusal: LoginRefusal,
    ) -> Result<(), MailboxError> {
        if !self.closed && self.attempt_is_current(command, world_generation) {
            self.command(true)?;
            self.login = LoginIntent::Withdrawn;
            self.error_hold = Some(LoginHold::ServerRefusal(refusal));
            self.turnover = false;
        }
        Ok(())
    }
}
