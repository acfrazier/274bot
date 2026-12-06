//! One role's trade of the phase: approach the rendezvous, then run the trade machine.
use super::super::super::compile::{StepContext, StepOutcome, StepPlan, StepRun};
use super::super::super::pair::*;
use super::super::super::prereq::walk::PrereqWalk;
use super::super::{begin_approach_walk, reach, settle_approach_walk, ApproachRecovery};
use super::args::Item;
use super::machine::TradeMachine;
use crate::native::{ActionError, ActionHandle, NativeActions};
use api::selected::FactKey;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

pub(super) struct TradePlan {
    pub(super) phase: FactKey,
    pub(super) tile: WorldTile,
    pub(super) give: Arc<[Item]>,
    pub(super) take: Arc<[Item]>,
    pub(super) budget: u16,
}
impl StepPlan for TradePlan {
    fn anchor(&self) -> Option<WorldTile> {
        Some(self.tile)
    }
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let port = cx.tick.pairs.ok_or(ActionError::Stale)?;
        let token = port
            .token(cx.tick.cx.run(), &self.phase)
            .map_err(PairError::action)?;
        let partner = port
            .settings(cx.tick.cx.run())
            .map_err(PairError::action)?
            .partner
            .ok_or(PairError::MissingPartner)
            .map_err(PairError::action)?;
        let request = reach::walk_request(self.tile, 1, None, cx.required_after);
        let mut recovery = ApproachRecovery::toward(&request);
        let mut walk = PrereqWalk::begin(request, cx.tick.actions, &mut cx.tick.cx)?;
        recovery.submitted(crate::native::WalkAttempt::Initial, &cx.tick.cx);
        let revoker = walk.revoker().ok_or(ActionError::Stale)?;
        port.register_action(&token, cx.tick.cx.run(), revoker)
            .map_err(PairError::action)?;
        Ok(Box::new(TradeRun {
            recovery,
            tile: self.tile,
            walk: Some(walk),
            approached: false,
            trade: None,
            args: Some(TradeArgs {
                port: port.shared(),
                token,
                partner,
                give: Arc::clone(&self.give),
                take: Arc::clone(&self.take),
                budget: self.budget,
            }),
        }))
    }
}

pub(super) struct TradeRun {
    pub(super) walk: Option<PrereqWalk>,
    /// The approach arrived: later polls trade instead of approaching.
    pub(super) approached: bool,
    pub(super) recovery: ApproachRecovery,
    pub(super) tile: WorldTile,
    pub(super) trade: Option<ActionHandle<TradeMachine>>,
    pub(super) args: Option<TradeArgs>,
}
impl TradeRun {
    /// The approach walk that settles this tick. `Some` ends the poll.
    pub(super) fn settle_approach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let walk = self.walk.as_mut()?;
        match walk.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(receipt)) => {
                self.walk = None;
                match settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
                    Poll::Pending => Some(Poll::Pending),
                    Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
                    Poll::Ready(Ok(_)) => {
                        self.approached = true;
                        None
                    }
                }
            }
        }
    }

    /// The approach failed and its episode permits another attempt: send it, and register its walk
    /// with the pairing port as the first was.
    pub(super) fn approach_again(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(args) = self.args.as_ref() else {
            return Poll::Ready(Err(ActionError::Stale));
        };
        let port = Arc::clone(&args.port);
        let token = args.token;
        let request = reach::walk_request(self.tile, 1, None, cx.required_after);
        let mut walk = match begin_approach_walk(&mut self.recovery, request, cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Ready(Ok(walk)) => walk,
        };
        let revoker = match walk.revoker() {
            Some(revoker) => revoker,
            None => return Poll::Ready(Err(ActionError::Stale)),
        };
        if let Err(error) = port.register_action(&token, cx.tick.cx.run(), revoker) {
            return Poll::Ready(Err(error.action()));
        }
        self.walk = Some(walk);
        Poll::Pending
    }

    /// Begins the trade machine once the approach has arrived. `Some` ends the poll; `None` polls
    /// the trade.
    pub(super) fn begin_trade(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.trade.is_some() {
            return None;
        }
        let Some(args) = self.args.as_ref().cloned() else {
            return Some(Poll::Ready(Err(ActionError::Stale)));
        };
        let port = Arc::clone(&args.port);
        let token = args.token;
        match cx.tick.actions.begin::<TradeMachine>(args, &mut cx.tick.cx) {
            Ok(handle) => {
                self.args = None;
                if let Err(error) = port.register_action(&token, cx.tick.cx.run(), handle.revoker())
                {
                    return Some(Poll::Ready(Err(error.action())));
                }
                self.trade = Some(handle);
                None
            }
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                Some(Poll::Pending)
            }
            Err(error) => Some(Poll::Ready(Err(error))),
        }
    }
}

impl StepRun for TradeRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(ended) = self.settle_approach(cx) {
            return ended;
        }
        if !self.approached {
            return self.approach_again(cx);
        }
        if let Some(ended) = self.begin_trade(cx) {
            return ended;
        }
        cx.tick.actions.poll(
            self.trade
                .as_ref()
                .expect("trade begins and registers its handle before polling"),
            &mut cx.tick.cx,
        )
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.walk = None;
        self.trade = None;
        self.args = None;
    }
}

#[derive(Clone)]
pub(super) struct TradeArgs {
    pub(super) port: Arc<dyn QuestPairPort>,
    pub(super) token: PairToken,
    pub(super) partner: AccountKey,
    pub(super) give: Arc<[Item]>,
    pub(super) take: Arc<[Item]>,
    pub(super) budget: u16,
}
