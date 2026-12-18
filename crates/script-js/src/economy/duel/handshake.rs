//! Frozen `ClueDuelHandshake`: challenge the partner outside the pens, then
//! validate the offer (partner, empty stakes, obstacle-only rules) and
//! accept it, rejecting anything mismatched, staked or stalled.

use super::{controls, screen};
use crate::economy::{with_scene, Host, Poll};
use crate::task::{Start, Tick};
use script::duel_arena::{
    duel_name,
    handshake::{Ask, HandshakeMemory},
};
use serde::Deserialize;
use serde_json::json;
use std::cell::RefCell;
use std::collections::VecDeque;

/// The `log` hook of the duel families' `runMachine` calls.
pub const LOG: usize = 0;

thread_local! {
    static HANDSHAKE: RefCell<HandshakeMemory> = RefCell::new(HandshakeMemory::default());
}

/// Forget the handshake memory.
pub(super) fn reset() {
    HANDSHAKE.with(|state| *state.borrow_mut() = HandshakeMemory::default());
}

/// A fresh frozen `new ClueDuelHandshake(partner, …)`.
pub(super) fn fresh(partner: &str) {
    let memory = HandshakeMemory::new(partner);
    HANDSHAKE.with(|state| *state.borrow_mut() = memory);
}

/// Forward queued log lines through the row's log hook `hook` (frozen
/// `log(...)`, a synchronous call). `false`: the row ended during a call.
pub fn flush_logs(host: &mut dyn Host, hook: usize, logs: &mut VecDeque<String>) -> bool {
    while let Some(line) = logs.pop_front() {
        if host.has(hook) && host.ask(hook, &[json!(line)]).is_err() {
            return false;
        }
    }
    true
}

fn decide(
    pages: &dyn crate::economy::scene::Pages,
    controls: api::game_data::DuelControls,
    ask: &Ask<'_>,
) -> script::duel_arena::handshake::Shake {
    HANDSHAKE
        .with_borrow_mut(|memory| memory.step(pages, screen(pages, controls), pages.here(), ask))
}

/// One bounded frozen `ClueDuelHandshake.tick` iteration.
pub fn handshake_tick(
    partner: &str,
    initiator: bool,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> bool {
    let Some(controls) = controls(host) else {
        return false;
    };
    let ask = Ask::new(partner, initiator, controls);
    let shake = with_scene(host, |scene| decide(scene.latest(), controls, &ask));
    if let Some(line) = shake.log {
        logs.push_back(line.to_string());
    }
    if let Some(op) = shake.op {
        host.emit(op);
    }
    shake.ok
}

#[derive(Deserialize)]
pub struct HandshakeArgs {
    partner: String,
    #[serde(default)]
    initiator: bool,
}

/// Frozen `ClueDuelHandshake.tick()`.
pub struct Handshake(HandshakeArgs);

impl Handshake {
    pub fn begin(args: HandshakeArgs, host: &mut dyn Host) -> Start<Self, bool> {
        if controls(host).is_none() || duel_name(&args.partner).is_empty() {
            Start::Refuse("duel-unavailable".into())
        } else {
            Start::Run(Self(args))
        }
    }

    pub fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        let mut logs = VecDeque::new();
        let result = handshake_tick(&self.0.partner, self.0.initiator, host, &mut logs);
        if !flush_logs(host, LOG, &mut logs) {
            return Tick::Wait;
        }
        Tick::Done(result)
    }
}
