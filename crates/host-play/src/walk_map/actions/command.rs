use super::*;

#[derive(Debug)]
pub struct MapCommand {
    pub(super) kind: ActionKind,
    pub(super) context: MapContext,
    pub(super) origin: Tile,
    pub(super) destination: Tile,
    pub(super) options: FindOptions,
    pub(super) danger_override: bool,
    pub(super) slot: String,
}
fn blocking_zones_for_walk(
    world: &NavWorld,
    origin: Tile,
    destination: Tile,
    mut options: FindOptions,
    slot: &WalkSlotRequest<'_>,
    arms: &WalkArms,
) -> Option<Vec<nav_planner::zones::ZoneKey>> {
    options.essence = arms
        .lock()
        .expect("arms mutex poisoned")
        .get(slot.name)
        .and_then(|arm| arm.lock().expect("arm mutex poisoned").essence());
    let from = world_tile(origin);
    let destination = world_tile(destination);
    let direct = nav_planner::router::find_blocking_zones(
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: slot.state,
            avoid: &[],
        },
        from,
        destination,
        options,
    )
    .filter(|keys| !keys.is_empty());
    if direct.is_some() || !options.allow_bank_fetch {
        return direct;
    }
    let missing = nav_planner::router::find_missing_item_reqs_with_avoid(
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: slot.state,
            avoid: &[],
        },
        from,
        destination,
        options,
    )?;
    match plan_bank_fetch(
        nav_planner::bank_fetch::BankFetchRequest {
            missing: &missing,
            bank: &nav_planner::bank_fetch::planning_rows(
                slot.bank.origin,
                &slot.bank.rows,
                &missing,
            ),
            stands: world.banks(),
            from,
            options,
        },
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: slot.state,
            avoid: &[],
        },
    ) {
        Err(BankFetchError::Access { blocked_zones, .. }) if !blocked_zones.is_empty() => {
            Some(blocked_zones)
        }
        _ => None,
    }
}
impl MapCommand {
    /// Carry the operator's one-walk danger override, not the effective zone grant.
    pub fn with_danger_override(mut self, danger_override: bool) -> Self {
        self.danger_override = danger_override;
        self
    }

    pub(crate) fn resolve_manual_danger(&mut self, globals: WalkGlobals) -> DangerDecision {
        let decision = globals.manual_decision(self.danger_override);
        // Only an explicit named subset is independent of the globals. The
        // frontends' all/none projection must agree with the admitted decision.
        if self.options.zones.is_all() || self.options.zones == nav_planner::zones::ZoneExempt::NONE
        {
            self.options.zones = decision.zones();
        }
        decision
    }

    pub fn destination(&self) -> Tile {
        self.destination
    }
    pub fn options(&self) -> FindOptions {
        self.options
    }
    pub fn context(&self) -> MapContext {
        self.context
    }
    pub fn origin(&self) -> Tile {
        self.origin
    }
    pub(super) fn slot_name<'a>(
        &'a self,
        focused: Option<&'a str>,
    ) -> Result<&'a str, ActionError> {
        if self.slot.is_empty() {
            focused.ok_or(ActionError::NoFocus)
        } else {
            Ok(self.slot.as_str())
        }
    }
    pub(super) fn check(&self, current: &MapContext, kind: ActionKind) -> Result<(), ActionError> {
        if self.kind != kind {
            return Err(ActionError::WrongAction);
        }
        if !self.context.dest_eq(current) {
            return Err(ActionError::Stale);
        }
        Ok(())
    }
    /// Shared offline/host seam. Production frontends use Play::map_walk, which
    /// additionally verifies the actual running slot and bound nav world.
    pub fn walk_on(
        self,
        world: &NavWorld,
        current: &MapContext,
        name: &str,
        facts: WalkOnFacts<'_>,
    ) -> Result<WalkRoute, ActionError> {
        self.walk_on_with_manual(world, current, name, facts, |_| None)
    }

    pub(crate) fn walk_on_with_manual(
        self,
        world: &NavWorld,
        current: &MapContext,
        name: &str,
        facts: WalkOnFacts<'_>,
        manual_prereq: impl FnOnce(&Route) -> Option<Box<crate::ManualWalkPrereqContext>>,
    ) -> Result<WalkRoute, ActionError> {
        let WalkOnFacts {
            state,
            bank,
            admission,
            arms,
        } = facts;
        self.check(current, ActionKind::Walk)?;
        self.check_endpoints_standable(world)?;
        let result = crate::walk_arm::arm_walk_on_with_prereq(
            crate::walk_arm::ArmRoute {
                world,
                from: self.origin,
                dest: self.destination,
                options: self.options,
                state,
                bank,
                admission,
                travellers: arms,
                focused: Some(name),
            },
            manual_prereq,
        );
        if let Some(err) = search_incomplete_error(&result) {
            return Err(err);
        }
        let result = match result {
            Err(crate::NoPath {
                detail,
                refusal: Some(refusal),
                ..
            }) if !matches!(
                &refusal,
                script::native::WalkRefusal::NoRouteWithinBounds { .. }
            ) =>
            {
                return Err(risk_refused(detail, refusal));
            }
            result => result,
        };
        if result.is_err() {
            // Diagnose a legal item-gated route before an all-exempt zone
            // detour: a cheaper unsafe walk must not hide an unpaid fare.
            if let Some(err) = self.unpaid_fare_error(world, state) {
                return Err(err);
            }
            if let Err(crate::NoPath {
                detail,
                refusal: Some(refusal),
                ..
            }) = result
            {
                return Err(risk_refused(detail, refusal));
            }
            let slot = WalkSlotRequest {
                name,
                state,
                snapshot: None,
                bank,
                risk_input: admission.input,
            };
            if let Some(err) = self.blocked_zones_error(world, &slot, arms) {
                return Err(err);
            }
        }
        match result {
            Ok(route) => Ok(route),
            Err(_) if !state.map_members => Err(self.members_refusal(world, state)),
            Err(_) => Err(ActionError::NoPath),
        }
    }

    /// Refuses an origin or destination that the planner cannot stand on.
    fn check_endpoints_standable(&self, world: &NavWorld) -> Result<(), ActionError> {
        if !safe_standable(world, world_tile(self.origin)) {
            return Err(ActionError::OriginNotStandable);
        }
        if !safe_standable(world, world_tile(self.destination)) {
            return Err(ActionError::Blocked);
        }
        Ok(())
    }

    /// The item shortfall of a route with no path, when the missing items are
    /// the cause.
    fn unpaid_fare_error(&self, world: &NavWorld, state: &WorldState) -> Option<ActionError> {
        let missing = nav_planner::router::find_missing_item_reqs(
            &world.collision,
            &world.graph,
            world_tile(self.origin),
            world_tile(self.destination),
            self.options,
            state,
        )?;
        let detail = route_supply_shortfall_detail(world, state, missing.iter().map(Into::into))?;
        Some(ActionError::InsufficientItems { detail })
    }

    /// The zones that block a route with no path, when the walk would cross them.
    fn blocked_zones_error(
        &self,
        world: &NavWorld,
        slot: &WalkSlotRequest<'_>,
        arms: &WalkArms,
    ) -> Option<ActionError> {
        let keys = blocking_zones_for_walk(
            world,
            self.origin,
            self.destination,
            self.options,
            slot,
            arms,
        )?;
        let zones = world
            .graph
            .zones
            .as_ref()
            .map(|table| BlockedZones::new(crate::zone_witness_items(table, &keys)));
        Some(ActionError::BlockedByZones { zones })
    }

    /// Why a route with no path is refused when the account lacks map members:
    /// members-only if a members world would route it, otherwise no path.
    fn members_refusal(&self, world: &NavWorld, state: &WorldState) -> ActionError {
        let members_state = state.clone().with_map_members(true);
        if nav_planner::router::find_with(
            &world.collision,
            &world.graph,
            world_tile(self.origin),
            world_tile(self.destination),
            self.options,
            &members_state,
        )
        .is_ok()
        {
            ActionError::MembersOnly
        } else {
            ActionError::NoPath
        }
    }
}
pub(super) fn manual_outer_walk(
    destination: Tile,
    find: FindOptions,
    intent_seq: u64,
    globals: WalkGlobals,
    decision: DangerDecision,
) -> (script::native::OuterWalk, bool) {
    let permission = |allowed| {
        if allowed {
            script::native::WalkBit::Allow
        } else {
            script::native::WalkBit::Inherit
        }
    };
    let handover_enabled =
        find.zones == nav_planner::zones::ZoneExempt::NONE || find.zones.is_all();
    (
        script::native::OuterWalk {
            identity: script::native::OuterIdentity::Manual { intent_seq },
            target: world_tile(destination),
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            avoid: Box::default(),
            cross: Box::default(),
            options: script::native::WalkOptions {
                allow_teleports: permission(find.allow_teleports),
                allow_wilderness: permission(find.allow_wilderness),
                allow_danger_zones: permission(decision.policy == RiskPolicy::Proceed),
                allow_prereq_dialogue: script::native::WalkBit::Inherit,
                allow_quest_start: script::native::WalkBit::Inherit,
            },
            allow_bank_fetch: find.allow_bank_fetch,
            prereq_allow: globals.manual_prereq_allow(),
        },
        handover_enabled,
    )
}

pub(super) fn clear_manual_no_path(arms: &WalkArms, name: &str, generation: u64) {
    let Some(arm) = arms.lock().expect("arms mutex poisoned").get(name).cloned() else {
        return;
    };
    let mut arm = arm.lock().expect("arm mutex poisoned");
    if arm.route.is_some() || arm.route_generation != generation {
        return;
    }
    arm.traveller.clear();
    arm.bank_fetch = None;
    arm.admission = None;
    arm.assessment = None;
    arm.last_assessment = None;
    arm.refusal = None;
    arm.refusal_detail = None;
    arm.admission_pending = false;
    arm.manual_prereq = None;
}

/// The search-incomplete refusal of a route search that could not finish.
fn search_incomplete_error(result: &Result<WalkRoute, crate::NoPath>) -> Option<ActionError> {
    let Err(crate::NoPath {
        incomplete_search,
        refusal,
        detail,
        ..
    }) = result
    else {
        return None;
    };
    if *incomplete_search
        || matches!(
            refusal.as_ref(),
            Some(script::native::WalkRefusal::SearchIncomplete { .. })
        )
    {
        Some(ActionError::SearchIncomplete {
            detail: detail.as_deref().map(str::to_owned).unwrap_or_else(|| {
                "Search stopped before it could determine whether a route exists".to_owned()
            }),
        })
    } else {
        None
    }
}

/// A route refused by its risk policy, with the refusal's own detail or its debug text.
fn risk_refused(
    detail: Option<std::sync::Arc<str>>,
    refusal: script::native::WalkRefusal,
) -> ActionError {
    let detail = detail
        .as_deref()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{refusal:?}"));
    ActionError::RiskRefused { refusal, detail }
}
