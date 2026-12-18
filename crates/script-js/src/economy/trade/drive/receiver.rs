//! The partner-header check and the receiver's offer-screen decision:
//! frozen `decideReceiverOfferScreen`, their product count and the
//! `receiverCanAccept` gate.

use super::hook::{GATE, MATCH, ON_MISSING, SET_STATUS};
use super::{Count, MetricFor, Next, PartnerTrade, ReceiverState, Screen, State, Tally};
use crate::economy::js::{js_number, js_string, truthy};
use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host};
use script::pair::partner::{
    decide_receiver_offer_screen, is_configured_partner, ReceiverOfferDecision,
};
use serde_json::{json, Value};
use std::ops::ControlFlow;

/// The posted partner header, trimmed; `None` when blank.
fn partner_header(host: &dyn Host) -> Option<String> {
    with_scene(host, |scene| header_of(scene.since_login()))
}

fn header_of(pages: &dyn Pages) -> Option<String> {
    let partner = pages.trade_partner()?.trim();
    (!partner.is_empty()).then(|| partner.to_string())
}

/// The `index`-th named row of their offer, read by `read`.
fn their_row<T>(host: &dyn Host, index: usize, read: impl Fn(&str, i32) -> T) -> Option<T> {
    with_scene(host, |scene| {
        their_row_in(scene.since_login(), index, &read)
    })
}

fn their_row_in<T>(pages: &dyn Pages, index: usize, read: &dyn Fn(&str, i32) -> T) -> Option<T> {
    let mut seen = 0;
    let mut found = None;
    pages.for_each_trade_theirs(&mut |row| {
        let Some(name) = row.name else {
            return ControlFlow::Continue(());
        };
        if seen == index {
            found = Some(read(name, row.count));
            return ControlFlow::Break(());
        }
        seen += 1;
        ControlFlow::Continue(())
    });
    found
}

impl PartnerTrade {
    /// The header check: a missing header, the giver's partner gate (a
    /// stranger is declined), or the receiver's product count. `None`: the
    /// giver's partner is configured, carry on.
    pub(super) fn check_partner(&mut self, host: &mut dyn Host) -> Option<Next> {
        let Some(who) = partner_header(host) else {
            if host.has(ON_MISSING) {
                self.state = State::Receiver(ReceiverState::Missing);
                return Some(Next::Call(ON_MISSING, Vec::new()));
            }
            return Some(self.missing(false));
        };
        if !self.receiver {
            let stranger = !is_configured_partner(Some(&who), &self.partners);
            return stranger.then(|| self.decline_stranger(&who));
        }
        self.state = State::Receiver(ReceiverState::Counting(Tally {
            why: Count::Decide,
            who,
            next: 0,
            total: 0.0,
        }));
        Some(Next::Continue)
    }

    pub(super) fn receive(
        &mut self,
        state: ReceiverState,
        reply: Option<Value>,
        host: &mut dyn Host,
    ) -> Next {
        match state {
            ReceiverState::Missing => {
                let decline = reply.as_ref().and_then(Value::as_str) == Some("decline");
                self.missing(decline)
            }
            ReceiverState::Counting(tally) => self.count(tally, reply, host),
            ReceiverState::Gate => self.gate_reply(reply.unwrap_or(Value::Null), host),
        }
    }

    /// Count their rows `theirProductMatch` accepts, one call per row.
    fn count(&mut self, mut tally: Tally, reply: Option<Value>, host: &mut dyn Host) -> Next {
        if reply.is_some_and(|matched| truthy(&matched)) {
            let units = their_row(host, tally.next - 1, |_, count| count.max(1)).unwrap_or(1);
            tally.total += f64::from(units);
        }
        if let Some(name) = their_row(host, tally.next, |name, _| name.to_string()) {
            tally.next += 1;
            self.state = State::Receiver(ReceiverState::Counting(tally));
            return Next::Call(MATCH, vec![json!(name)]);
        }
        match tally.why {
            Count::Decide => self.decide(tally.who, tally.total, host),
            Count::Gate => self.gate(tally.total, host),
        }
    }

    fn gate_reply(&mut self, gate: Value, host: &mut dyn Host) -> Next {
        let ok = gate == Value::Bool(true) || gate.get("ok") == Some(&Value::Bool(true));
        if ok {
            return self.accept_receiver(host);
        }
        let reason = match &gate {
            Value::Object(fields) if fields.contains_key("reason") => fields["reason"].clone(),
            _ => json!("receiver cannot accept offer"),
        };
        let line = format!("trade: declining ({})", js_string(&reason));
        let status = self.label("declining", "mule: declining trade");
        self.decline(status, line, reason)
    }

    /// `onMissingPartner?.() ?? 'wait'`.
    fn missing(&mut self, decline: bool) -> Next {
        if decline {
            let status = self.label("declining", "mule: declining trade");
            return self.decline(
                status,
                "trade: declining — partner name never appeared on the modal".into(),
                json!("partner header timeout"),
            );
        }
        let status = self.label("waitHeader", "mule: reading partner");
        self.say(SET_STATUS, status);
        self.state = State::WaitTick;
        Next::Wait
    }

    fn decline_stranger(&mut self, who: &str) -> Next {
        self.decline_offer(format!("not a configured partner ({who})"))
    }

    fn decline_offer(&mut self, reason: String) -> Next {
        let status = self.label("declining", "mule: declining trade");
        self.decline(
            status,
            format!("trade: declining ({reason})"),
            json!(reason),
        )
    }

    /// Frozen `decideReceiverOfferScreen` with a posted header; `theirN` is
    /// counted again for the gate.
    fn decide(&mut self, who: String, their_count: f64, host: &mut dyn Host) -> Next {
        match decide_receiver_offer_screen(
            Some(&who),
            &self.partners,
            Screen::read(host).mine_len as f64,
            their_count,
        ) {
            ReceiverOfferDecision::Decline(reason) => return self.decline_offer(reason),
            ReceiverOfferDecision::WaitOffer => {
                let status = self.label("waitOffer", "mule: waiting for product offer");
                self.say(SET_STATUS, status);
                self.state = State::WaitTick;
                return Next::Wait;
            }
            ReceiverOfferDecision::WaitHeader => return self.missing(false),
            ReceiverOfferDecision::Accept => {}
        }
        self.state = State::Receiver(ReceiverState::Counting(Tally {
            why: Count::Gate,
            who,
            next: 0,
            total: 0.0,
        }));
        Next::Continue
    }

    fn gate(&mut self, their_n: f64, host: &mut dyn Host) -> Next {
        if host.has(GATE) {
            self.state = State::Receiver(ReceiverState::Gate);
            return Next::Call(GATE, vec![js_number(their_n)]);
        }
        self.accept_receiver(host)
    }

    fn accept_receiver(&mut self, host: &mut dyn Host) -> Next {
        let status = self.label("accepting", "mule: accepting product");
        self.say(SET_STATUS, status);
        self.metric(MetricFor::AcceptBefore { status: None }, host)
    }
}
