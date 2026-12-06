use super::*;
use api::snapshot::GameSnapshot;

impl ScriptWalkArm {
    /// Re-find an estimated endpoint against newly observed live geometry
    /// without replacing the owning script action; the caller removes the old
    /// follow first and only calls this with no worker/bank session active.
    /// `danger` is the walk's own decision.
    pub(crate) fn refresh_route_in_snapshot(
        mut self,
        snapshot: &GameSnapshot,
        ask: RouteAsk,
    ) -> bool {
        self.queue_route_impl(ask, Some(snapshot), RouteCompletion::default())
    }

    pub(super) fn gate_route(&self, bot: &mut NavBot, gate: RouteGate<'_>) -> Option<bool> {
        let RouteGate {
            to,
            radius,
            key,
            exclusions,
            retarget,
            request_id,
            native,
            loc_id,
            arrival,
            compat_tile_intent,
        } = gate;
        if native.is_some() && bot.native_walk.as_ref().is_some_and(|owner| !owner.live()) {
            // The owner cancelled or replaced its previous walk: that follow
            // (and any bank session it latched) is abandoned, not in flight.
            crate::script_runtime::script_walk::abort_walk_on_bot(bot);
        }
        let refuse = |bot: &mut NavBot| match native {
            Some(owner) => bot.refuse_native_with_detail(
                owner.clone(),
                Some(Arc::from(format!(
                    "native walk refused: route admission is blocked by active work; \
                     {:?} target {to:?}, radius {radius}",
                    arrival
                ))),
            ),
            None => bot.note_failure(bot.route_generation, request_id, to, radius, key.2),
        };
        if bot.bank_fetch.is_some() || (!retarget && (bot.has_route() || bot.route_work_pending()))
        {
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route refused-in-flight dest={to:?} r={radius} request_id={request_id} \
                     bank_fetch={} retarget={retarget} route={} route_work_pending={}",
                    bot.bank_fetch.is_some(),
                    bot.has_route(),
                    bot.route_work_pending()
                )
            });
            refuse(bot);
            return Some(false);
        }
        if bot.requested_route == Some(key)
            && bot.requested_exclusions.as_deref() == exclusions.as_deref()
            && bot.route_loc_id == loc_id
            && bot.route_arrival == arrival
            && bot.route_compat_tile_intent == compat_tile_intent
            && (bot.route_work_pending() || bot.has_route())
        {
            // Same-id retransmission and legacy request_id 0 keep the
            // in-flight find. A later distinct nonzero wait is refused
            // without restarting search or reassigning the armed id.
            if request_id != 0 && request_id != bot.walk_request_id {
                log_walk_arm(&self.name, || {
                    format!(
                        "queue_route coalesced-refused-distinct-id dest={to:?} r={radius} \
                         request_id={request_id} armed_id={}",
                        bot.walk_request_id
                    )
                });
                refuse(bot);
                return Some(false);
            }
            log_walk_arm(&self.name, || {
                format!(
                    "queue_route coalesced dest={to:?} r={radius} request_id={request_id} \
                     generation={}",
                    bot.route_generation
                )
            });
            return Some(true);
        }
        None
    }
}
