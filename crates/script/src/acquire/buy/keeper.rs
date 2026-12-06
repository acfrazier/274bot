//! The keeper side of a buy: the keeper choice and approach walks, refusal
//! recovery, the restock wait, the open-page facts, and the action that sends
//! one open decision.

use super::{
    ApproachCause, BuyMachine, BuyRequest, OpeningTrade, Phase, RestockWait, RESTOCK_OBSERVE_TICKS,
};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{
    ActionContext, ActionError, NativeMachine, WalkRecoveryFailure, WalkRecoveryFrame,
};
use crate::quester::families::reach::walk_request;
use crate::reach_rules::flood;
use crate::shop_open::{self, Decision, Facts, Keeper, OpenCore, Session};
use api::shop_facts::RestockFact;
use std::sync::Arc;
use std::task::Poll;

impl BuyMachine {
    /// The held count is short and the shop row is empty: keep reading the open
    /// page while the content restocks the item and the bound is not used up.
    /// `None` keeps waiting; `Some` is the failure with its last detail. The
    /// bound starts at the first empty read and covers every unit still
    /// missing then: the first unit arrives within one rate (the next engine
    /// tick that is a multiple of it) and each later one a rate after, as long as
    /// the stock stays under its baseline, which buying what arrives ensures
    /// (`World.ts:1183-1187`).
    pub(super) fn await_restock(&mut self, held: i32, tick: u64) -> Option<ActionError> {
        let rate = match self.request.restock.as_ref()? {
            RestockFact::Every { ticks } => u64::from(*ticks),
            RestockFact::Never(reason) => {
                return Some(ActionError::Failed(Arc::from(format!(
                    "shop lacks requested item ({reason}; held {held} of {})",
                    self.request.qty
                ))));
            }
        };
        let missing = u64::try_from(self.request.qty - held).unwrap_or(0);
        let wait = self.restock_wait.get_or_insert(RestockWait {
            started: tick,
            deadline: tick
                .saturating_add(missing.saturating_mul(rate))
                .saturating_add(RESTOCK_OBSERVE_TICKS),
            empty: true,
        });
        wait.empty = true;
        if tick < wait.deadline {
            return None;
        }
        Some(ActionError::Failed(Arc::from(format!(
            "shop did not restock {} within {} ticks (the content restocks one unit every {rate} ticks; held {held} of {})",
            self.request.item_name,
            wait.deadline - wait.started,
            self.request.qty
        ))))
    }

    pub(super) fn keeper_needs_approach(route: shop_open::KeeperRoute) -> bool {
        match route {
            shop_open::KeeperRoute::Steps(steps) => steps > 0,
            shop_open::KeeperRoute::Unreachable => true,
            shop_open::KeeperRoute::Unknown(distance) => distance > 1,
        }
    }

    /// Apply the engine's reach rule to one core decision. A Trade sent from
    /// a distance makes the server walk the player and follow the keeper;
    /// only "I can't reach that!" shows that the keeper is unreachable
    /// (`client.rs:4244-4282`, `OpNpcHandler.ts:46-49`, `Player.ts:423`,
    /// `Player.ts:1255-1302`). `refused` is a fresh refusal of this open's
    /// Trade. Spent Trades and a missing keeper stay terminal.
    ///
    /// One open then sends at most [`shop_open::OPEN_ATTEMPTS`] Trades and
    /// at most three walk episodes: the core's walk to a keeper that is
    /// unreachable before the first Trade, the free recovery walk after the
    /// first refusal, and one wander replan after the second refusal, only
    /// when the keeper moved. The third refusal spends the last Trade, so
    /// no walk follows it. Each walk episode has at most two requests:
    /// the initial approach and one fresh plan to that keeper.
    pub(super) fn adapt(
        &mut self,
        decision: Decision,
        refused: bool,
        cx: &ActionContext<'_>,
    ) -> Decision {
        let trades_left = self.open.trades_left() > 0;
        let decision = match decision {
            Decision::Trade(_) | Decision::Walk(_) | Decision::Failed(_)
                if refused && trades_left =>
            {
                match Self::keeper(&self.request, self.keeper_index, cx) {
                    Some(keeper) if Self::keeper_needs_approach(keeper.route) => {
                        return self.recover_from_refusal(&keeper);
                    }
                    _ => decision,
                }
            }
            // A timeout is not proof that the server cannot path the player,
            // and neither is a local route that is still closed after a walk.
            // Send Trade to the keeper's current index instead of walking.
            Decision::Walk(_) | Decision::Failed(_) if self.trade_attempted && trades_left => {
                Self::keeper(&self.request, self.keeper_index, cx).map_or(decision, Decision::Trade)
            }
            decision => decision,
        };
        if matches!(decision, Decision::Walk(_)) {
            self.walk_cause = ApproachCause::Unreachable;
        }
        decision
    }

    /// The server refused this open's Trade with "I can't reach that!" and
    /// the keeper still needs an approach. As in Dialogue, the first refusal
    /// gets one recovery walk (`dialogue.rs:885-899`). A later refusal gets
    /// a walk only when the keeper's observed tile changed since the last
    /// walk, and that walk spends one wander replan
    /// (`dialogue.rs:1376-1383`). A refusal at an unchanged tile is terminal.
    fn recover_from_refusal(&mut self, keeper: &Keeper) -> Decision {
        let tile = keeper.tile;
        if !self.refusal_walked {
            self.refusal_walked = true;
            self.walk_cause = ApproachCause::Refusal;
            return Decision::Walk(tile);
        }
        match self.walk_target {
            Some(last) if last != tile => {
                if self.approach_replans_left == 0 {
                    return Decision::Failed(Arc::from(format!(
                        "the server refused the Trade again with \"I can't reach that!\" after the keeper moved from ({}, {}, level {}) to ({}, {}, level {}), route {:?}; no wander replan is left (the keeper's wander range allows {} in all)",
                        last.x,
                        last.z,
                        last.level,
                        tile.x,
                        tile.z,
                        tile.level,
                        keeper.route,
                        self.approach_replans_total,
                    )));
                }
                self.approach_replans_left -= 1;
                self.walk_cause = ApproachCause::Refusal;
                Decision::Walk(tile)
            }
            _ => Decision::Failed(Arc::from(format!(
                "the server refused the Trade again with \"I can't reach that!\" after the recovery walk; the keeper did not move from ({}, {}, level {}), route {:?}",
                tile.x, tile.z, tile.level, keeper.route,
            ))),
        }
    }

    /// The keeper walk failed and its bounded retries are spent. The text
    /// says why the walk went out and keeps the last receipt's reason.
    fn walk_failure(&self) -> Decision {
        match self.walk_cause {
            ApproachCause::Unreachable => OpenCore::walk_failed(self.last_walk_failure.as_deref()),
            ApproachCause::Refusal => {
                let target = self.walk_target.map_or_else(
                    || "an unobserved tile".to_owned(),
                    |tile| format!("({}, {}, level {})", tile.x, tile.z, tile.level),
                );
                Decision::Failed(Arc::from(format!(
                    "the recovery walk to the keeper at {target} after \"I can't reach that!\" failed; last walk failure: {}",
                    self.last_walk_failure.as_deref().unwrap_or("none")
                )))
            }
        }
    }

    pub(super) fn open_failure(&self, reason: Arc<str>) -> ActionError {
        ActionError::Failed(Arc::from(format!(
            "shop did not open. Last detail: {reason}"
        )))
    }

    pub(super) fn open_facts(&mut self, cx: &ActionContext<'_>) -> (Facts, bool) {
        let mut facts = open_facts(cx);
        let reach_failure = self
            .opening_trade
            .is_some_and(|trade| trade.rejected(&facts));
        if reach_failure {
            // A fresh server refusal is the evidence that justifies an approach.
            self.opening_trade = None;
        }
        // Idle's ready path is not page adoption: only this opening Trade's
        // response may make the page usable to the stage.
        facts.usable &= self.opening_trade.is_some();
        (facts, reach_failure)
    }

    pub(super) fn keeper(
        request: &BuyRequest,
        keeper_index: Option<i32>,
        cx: &ActionContext<'_>,
    ) -> Option<Keeper> {
        let snapshot = cx.snapshot();
        let npcs = snapshot.npcs()?;
        let here = snapshot.local_player()?.value.player.network;
        let view = flood::live(snapshot.reach().map(|reach| reach.value), Some(here));
        let candidates = npcs
            .value
            .iter()
            .filter(|npc| npc.r#type == usize::try_from(request.npc_id).ok())
            .filter(|npc| index_matches(npc.index, keeper_index))
            .map(|npc| shop_open::Candidate {
                name: npc.name.as_deref().unwrap_or(&request.npc_name),
                action: trade_action(&npc.actions),
                index: i32::try_from(npc.index).unwrap_or(-1),
                tile: npc.network,
                size: npc.size,
                distance: api::query::chebyshev_to(here, npc.network),
            });
        shop_open::choose_keeper(candidates, view.map(|view| (view, here)))
    }

    pub(super) fn act(
        &mut self,
        decision: Decision,
        facts: &Facts,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<bool, ActionError>> {
        match decision {
            Decision::Wait => Poll::Ready(Ok(false)),
            Decision::Opened => Poll::Ready(Ok(true)),
            Decision::Failed(reason) => Poll::Ready(Err(self.open_failure(reason))),
            Decision::Trade(keeper) => {
                std::task::ready!(crate::native::defer_budget(cx.emit(InteractReq::Npc {
                    name: keeper.name.clone(),
                    action: keeper.action.clone(),
                    index: Some(keeper.index),
                })))?;
                self.opening_trade = None;
                self.trade_attempted = true;
                self.open.traded(facts, &keeper);
                self.opening_trade = facts.tick.map(|tick| OpeningTrade {
                    tick,
                    chat_mark: facts.chat_seq,
                });
                Poll::Ready(Ok(false))
            }
            Decision::Walk(tile) => {
                let attempt = std::task::ready!(self.walk_retry.next(WalkRecoveryFrame::new(cx)))
                    .map_err(|error| self.keeper_walk_error(error))?;
                let walk = std::task::ready!(crate::native::defer_budget(Walk::begin(
                    walk_request(tile, 1, None, cx.evidence()),
                    cx,
                )))?;
                self.walk_retry
                    .submitted(attempt, WalkRecoveryFrame::new(cx), None);
                self.walk_target = Some(tile);
                self.phase = Phase::Walk(Box::new(walk));
                Poll::Ready(Ok(false))
            }
        }
    }

    pub(super) fn keeper_walk_error(&self, failure: WalkRecoveryFailure) -> ActionError {
        match failure.into_action_error() {
            ActionError::Blocked(_) => match self.walk_failure() {
                Decision::Failed(reason) => self.open_failure(reason),
                _ => unreachable!("walk failure never opens a shop"),
            },
            typed => typed,
        }
    }
}

pub(super) fn chat_watermark(cx: &ActionContext<'_>) -> i32 {
    let snapshot = cx.snapshot();
    let Some(lines) = snapshot.chat_lines(0) else {
        return 0;
    };
    lines
        .value
        .iter()
        .map(|line| line.sequence)
        .max()
        .unwrap_or(0)
}

fn open_facts(cx: &ActionContext<'_>) -> Facts {
    let evidence = cx.evidence();
    let snapshot = cx.snapshot();
    let (chat_seq, cant_reach_seq) = match snapshot.chat_lines(0) {
        Some(lines) => lines.value.iter().fold((0, 0), |(all, refused), line| {
            let refused_here =
                line.username.is_none() && line.type_ == 0 && shop_open::is_cant_reach(&line.text);
            (
                all.max(line.sequence),
                if refused_here {
                    refused.max(line.sequence)
                } else {
                    refused
                },
            )
        }),
        None => (0, 0),
    };
    Facts {
        tick: Some(evidence.tick),
        session: Session {
            epoch: evidence.run.run,
            login: evidence.run.session,
        },
        chat_seq,
        cant_reach_seq,
        usable: cx
            .snapshot()
            .shop()
            .is_some_and(|shop| shop.value.open && !shop.value.stock.is_empty()),
        trade_taken: cx.interaction_event_spent(),
    }
}

/// Whether a keeper at `npc_index` is the wanted index, or any when unset.
fn index_matches(npc_index: usize, wanted: Option<i32>) -> bool {
    wanted.is_none_or(|index| i32::try_from(npc_index) == Ok(index))
}

/// The keeper's Trade action: the first option that `is_trade_op` accepts.
fn trade_action(actions: &[Option<String>]) -> Option<&str> {
    actions
        .iter()
        .flatten()
        .find(|op| shop_open::is_trade_op(op))
        .map(String::as_str)
}
