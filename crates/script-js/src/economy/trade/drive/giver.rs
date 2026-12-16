//! The giver's offer over `productNamesToOffer()`, its wait for the offer
//! to register, and the frozen `Trade.decline()` either role ends with.

use super::hook::{NAMES, ON_DECLINE, READY, SET_STATUS};
use super::{truthy_or, GiverState, MetricFor, Next, PartnerTrade, Screen, Stable, State};
use crate::economy::js::{join_items, js_string};
use crate::economy::trade::{offer_all, Decline, Declining};
use crate::economy::Host;
use crate::trade_screen::TRADE_OFFER_WAIT_MS;
use serde_json::{json, Value};

impl PartnerTrade {
    pub(super) fn give(
        &mut self,
        state: GiverState,
        reply: Option<Value>,
        host: &mut dyn Host,
    ) -> Next {
        match state {
            GiverState::Ready => {
                if truthy_or(reply, || Screen::read(host).mine_len > 0) {
                    let status = self.label("acceptingOffer", "mule: accepting handoff");
                    let want = MetricFor::AcceptBefore {
                        status: Some(status),
                    };
                    return self.metric(want, host);
                }
                self.state = State::Giver(GiverState::Names);
                Next::Call(NAMES, Vec::new())
            }
            GiverState::Names => self.offer(reply.unwrap_or(Value::Null), host),
            GiverState::OfferWait { stable } => self.offer_wait(stable, reply, host),
        }
    }

    /// `myOfferReady?.() ?? Trade.myOffer().length > 0`, then the frozen
    /// wait for the offer to register.
    fn offer_wait(
        &mut self,
        mut stable: Stable,
        reply: Option<Value>,
        host: &mut dyn Host,
    ) -> Next {
        if host.has(READY) && reply.is_none() {
            self.state = State::Giver(GiverState::OfferWait { stable });
            return Next::Call(READY, Vec::new());
        }
        let ready = truthy_or(reply, || Screen::read(host).mine_len > 0);
        let settled = ready || Screen::read(host).confirm || stable.poll(host);
        if !settled && !host.clock().bound_reached() {
            self.state = State::Giver(GiverState::OfferWait { stable });
            return Next::Wait;
        }
        if stable.poll(host) && !Screen::read(host).active() {
            self.log(
                "trade: window closed while waiting for the offer to register — partner declined, walked or cancelled"
                    .into(),
            );
        }
        Next::Done
    }

    /// The giver's offer step over `productNamesToOffer()`.
    fn offer(&mut self, names: Value, host: &mut dyn Host) -> Next {
        let Value::Array(names) = names else {
            return Next::Fail(
                "driveActivePartnerTrade: productNamesToOffer() did not return a list".into(),
            );
        };
        if names.is_empty() {
            return self.decline(
                json!("mule: nothing to offer — declining"),
                "trade: declining (nothing to offer)".into(),
                json!("nothing to offer"),
            );
        }
        let joined = join_items(&names, ", ");
        let status = self.label("offering", &format!("mule: offering {joined}"));
        self.say(SET_STATUS, status);
        if !self.offer_each(&names, host) {
            return self.decline(
                json!("mule: declining trade"),
                "trade: declining (offerAll failed for every product)".into(),
                json!("offerAll failed"),
            );
        }
        host.clock().arm(TRADE_OFFER_WAIT_MS);
        self.state = State::Giver(GiverState::OfferWait {
            stable: Stable::default(),
        });
        Next::Wait
    }

    /// `Trade.offerAll` on each name, logging each failure; whether any
    /// offer went out.
    fn offer_each(&mut self, names: &[Value], host: &mut dyn Host) -> bool {
        let mut any = false;
        for name in names {
            let name = js_string(name);
            if offer_all(&name, host).is_ok() {
                any = true;
            } else {
                self.log(format!("mule: offerAll failed for {name}"));
            }
        }
        any
    }

    /// Frozen `Trade.decline()`: the button now, its wait from the next
    /// tick; then the decline log and `onDecline?.(reason)`.
    pub(super) fn declining(
        &mut self,
        reason: Value,
        mut decline: Option<Decline>,
        begun: bool,
        host: &mut dyn Host,
    ) -> Next {
        let ended = if begun {
            decline
                .as_mut()
                .is_none_or(|decline| matches!(decline.step(host), Declining::Done(_)))
        } else {
            decline = Decline::begin(host);
            decline.is_none()
        };
        if !ended {
            self.state = State::Declining {
                reason,
                decline,
                begun: true,
            };
            return Next::Wait;
        }
        let screen = Screen::read(host);
        self.log(format!(
            "trade: decline clicked — screen now {}",
            screen.name()
        ));
        if host.has(ON_DECLINE) {
            self.say(ON_DECLINE, reason);
        }
        Next::Done
    }

    /// `setStatus(status)`, `log(line)`, `Trade.decline()`, the decline log
    /// and `onDecline?.(reason)`.
    pub(super) fn decline(&mut self, status: Value, line: String, reason: Value) -> Next {
        self.say(SET_STATUS, status);
        self.log(line);
        self.state = State::Declining {
            reason,
            decline: None,
            begun: false,
        };
        Next::Continue
    }
}
