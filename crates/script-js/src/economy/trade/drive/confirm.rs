//! The confirm-screen accept and the offer-screen accept either role ends
//! with, and their frozen screen waits.

use super::hook::SET_STATUS;
use super::{AcceptState, ConfirmState, MetricFor, Next, PartnerTrade, Screen, State};
use crate::economy::js::to_number;
use crate::economy::trade::accept;
use crate::economy::Host;
use crate::trade_screen::{ScreenDriver, WaitEnd, TRADE_CONFIRM_WAIT_MS, TRADE_OFFER_WAIT_MS};
use serde_json::Value;

impl PartnerTrade {
    pub(super) fn confirm(
        &mut self,
        state: ConfirmState,
        reply: Option<Value>,
        host: &mut dyn Host,
    ) -> Next {
        match state {
            ConfirmState::Baseline => match reply {
                Some(value) if !value.is_null() => self.confirm_click(to_number(&value), host),
                _ => self.metric(MetricFor::ConfirmBefore, host),
            },
            ConfirmState::Accept { before } => {
                if let Some(fail) = self.accept(host) {
                    return fail;
                }
                host.clock().arm(TRADE_CONFIRM_WAIT_MS);
                let driver = ScreenDriver::after_confirm();
                self.state = State::Confirm(ConfirmState::Wait { before, driver });
                Next::Wait
            }
            ConfirmState::Wait { before, driver } => self.confirm_wait(before, driver, host),
            ConfirmState::Settle { before } => {
                self.metric(MetricFor::ConfirmDelta { before }, host)
            }
        }
    }

    /// The wait after the confirm accept. Once the modal reports closed,
    /// settle a beat before reading the metric.
    fn confirm_wait(&mut self, before: f64, mut driver: ScreenDriver, host: &mut dyn Host) -> Next {
        let screen = Screen::read(host);
        let now = host.clock().now();
        let end = driver.poll(screen.kind(), now, host.clock().bound_reached());
        if end == WaitEnd::Waiting {
            self.state = State::Confirm(ConfirmState::Wait { before, driver });
            return Next::Wait;
        }
        let outcome = if end == WaitEnd::Closed {
            "satisfied"
        } else {
            "TIMED OUT"
        };
        self.log(format!(
            "trade: confirm wait {outcome} after the last click — screen now {}",
            screen.name()
        ));
        if screen.active() {
            self.log("mule: confirm still open after wait — partner may not have accepted".into());
            return Next::Done;
        }
        self.state = State::Confirm(ConfirmState::Settle { before });
        Next::Wait
    }

    pub(super) fn confirm_click(&mut self, before: f64, host: &mut dyn Host) -> Next {
        self.log(format!(
            "trade: clicking Accept on the confirm screen ({})",
            Screen::read(host).name()
        ));
        self.state = State::Confirm(ConfirmState::Accept { before });
        Next::Continue
    }

    pub(super) fn accept_offer(&mut self, state: AcceptState, host: &mut dyn Host) -> Next {
        match state {
            AcceptState::Click { before } => {
                if let Some(fail) = self.accept(host) {
                    return fail;
                }
                host.clock().arm(TRADE_OFFER_WAIT_MS);
                let driver = ScreenDriver::after_offer();
                self.state = State::Accept(AcceptState::Wait { before, driver });
                Next::Wait
            }
            AcceptState::Wait { before, driver } => self.accept_wait(before, driver, host),
        }
    }

    fn accept_wait(&mut self, before: f64, mut driver: ScreenDriver, host: &mut dyn Host) -> Next {
        let screen = Screen::read(host);
        let now = host.clock().now();
        match driver.poll(screen.kind(), now, host.clock().bound_reached()) {
            WaitEnd::Waiting => {
                self.state = State::Accept(AcceptState::Wait { before, driver });
                Next::Wait
            }
            WaitEnd::Confirm => {
                self.log("trade: offer accepted — confirm screen is up".into());
                Next::Done
            }
            WaitEnd::Closed => self.metric(MetricFor::AcceptAfter { before }, host),
            WaitEnd::TimedOut => {
                self.log(format!(
                    "trade: offer-accept wait TIMED OUT — screen now {}",
                    screen.name()
                ));
                Next::Done
            }
        }
    }

    pub(super) fn accept_click(
        &mut self,
        status: Option<Value>,
        before: f64,
        host: &mut dyn Host,
    ) -> Next {
        if let Some(status) = status {
            self.say(SET_STATUS, status);
        }
        self.log(format!(
            "trade: clicking Accept on the offer screen ({})",
            Screen::read(host).name()
        ));
        self.state = State::Accept(AcceptState::Click { before });
        Next::Continue
    }

    /// Frozen `Trade.accept()`: the posted accept button. A missing control
    /// is a host gap and fails closed; no screen sends nothing, as frozen.
    fn accept(&mut self, host: &mut dyn Host) -> Option<Next> {
        match accept(host) {
            Err("no-accept") => Some(Next::Fail(
                "not impl: driveActivePartnerTrade: no-accept".into(),
            )),
            _ => None,
        }
    }
}
