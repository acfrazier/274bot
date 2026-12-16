//! The clue Duel Arena rows over [`script::economy::duel`], and its
//! row-less service ops.

use crate::compat::economy_host::{scene_lens, settle};
use crate::compat::task_host::begin;
use crate::machine::{Begin, Cx, Family, Step};
use script::economy::duel::travel::TravelStep;
use script::economy::duel::{self, close, handshake, travel};
use script::interact::InteractReq;
use serde_json::Value;

/// Frozen `ClueDuelHandshake.tick()` ([`handshake::Handshake`]).
pub(crate) struct DuelHandshake(handshake::Handshake);

impl Family for DuelHandshake {
    const NAME: &'static str = "clue_duel_handshake";
    const KICK_ON_START: bool = true;
    const CALLBACKS: &'static [&'static str] = &["log"];
    type Args = handshake::HandshakeArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(handshake::Handshake::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        settle(self.0.step(cx))
    }
}

/// Frozen `ClueDuelHelper.execute()` ([`travel::Helper`]).
pub(crate) struct DuelHelper(travel::Helper);

impl Family for DuelHelper {
    const NAME: &'static str = "clue_duel_helper";
    const KICK_ON_START: bool = true;
    const CALLBACKS: &'static [&'static str] = &["log"];
    type Args = travel::HelperArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(travel::Helper::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        settle(self.0.step(cx))
    }

    fn release(&self) -> Option<InteractReq> {
        self.0.release()
    }
}

/// Frozen `walkAcrossClueDuel` / `leaveClueDuel` ([`travel::Travel`]).
pub(crate) struct DuelTravel(travel::Travel);

impl Family for DuelTravel {
    const NAME: &'static str = "clue_duel_travel";
    const EXCLUSIVE: bool = true;
    const KICK_ON_START: bool = true;
    const CALLBACKS: &'static [&'static str] = &["log"];
    type Args = travel::TravelArgs;
    type Output = bool;

    fn begin(args: Self::Args, _cx: &mut Cx<'_>) -> Begin<Self> {
        begin(travel::Travel::begin(args), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        settle(self.0.step(cx))
    }

    fn release(&self) -> Option<InteractReq> {
        self.0.release()
    }
}

/// Frozen `Duel.cancel()` / `Duel.closeWin()` ([`close::Close`]).
pub(crate) struct DuelClose(close::Close);

impl Family for DuelClose {
    const NAME: &'static str = "duel_close";
    const EXCLUSIVE: bool = true;
    type Args = close::CloseArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(close::Close::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        settle(self.0.step(cx))
    }
}

/// The duel service ops the shim calls without a row.
pub(crate) fn dispatch(request: &Value) -> Value {
    let controls =
        crate::scene::selected_data::selected_data().and_then(|data| data.duel_controls().copied());
    scene_lens(|scene| duel::dispatch(request, scene, controls))
}
