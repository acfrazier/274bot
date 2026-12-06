use super::*;

/// The compatibility walk: a request-scoped wrapper that owns one logical
/// walk across its inner native attempts, and the door-crossing observation
/// armed for it.
pub(crate) trait CompatWalkBot {
    fn arm_door_crossing(&mut self, request_id: u64, enabled: bool);
    fn tracks_door_crossing(&self) -> bool;
    fn retain_compat_walk(
        &mut self,
        request_id: u64,
        options: script::native::WalkOptions,
        prereq_allow: script::native::PrereqAllow,
    ) -> bool;
    fn compat_walk_run(&self) -> Option<api::selected::RunKey>;
    fn compat_walk_context_current(&self) -> bool;
    fn compat_walk_direct_terminal(&self) -> bool;
    fn compat_walk_native_policy(
        &self,
        run: api::selected::RunKey,
    ) -> Option<(FindOptions, Option<Arc<ScriptRouteExclusions>>)>;
    fn compat_walk_is_following(
        &self,
        request_id: u64,
        key: (WorldTile, i32, bool, bool, bool),
        exclusions: &ScriptRouteExclusions,
    ) -> bool;
    fn retire_compat_walk(&mut self, request_id: u64) -> bool;
    fn compat_walk_refusal(&self) -> Option<&Arc<api::prereq_knowledge::RefusalObservation>>;
    fn take_compat_walk_handover(&mut self, here: WorldTile)
        -> Option<script::native::WalkHandover>;
    fn compat_walk_handed_over(&self) -> bool;
    fn complete_compat_walk(
        &mut self,
        request_id: u64,
        end: script::native::WalkEnd,
        detail: Option<Arc<str>>,
    ) -> bool;
}

impl CompatWalkBot for NavBot {
    fn compat_walk_run(&self) -> Option<api::selected::RunKey> {
        self.compat_walk.as_ref().map(|walk| walk.run)
    }

    fn compat_walk_context_current(&self) -> bool {
        let Some(walk) = self.compat_walk.as_ref() else {
            return false;
        };
        self.quest_context
            .as_ref()
            .is_some_and(|context| context.stamp.run == walk.run)
    }

    fn compat_walk_direct_terminal(&self) -> bool {
        self.compat_walk.as_ref().is_some_and(|walk| {
            walk.outer.is_some()
                && self.walk_outcome_seq != 0
                && walk.generation == self.walk_outcome_generation
                && walk.request_id == self.walk_outcome_request_id
        })
    }

    fn compat_walk_native_policy(
        &self,
        run: api::selected::RunKey,
    ) -> Option<(FindOptions, Option<Arc<ScriptRouteExclusions>>)> {
        let walk = self.compat_walk.as_ref()?;
        if walk.run != run || walk.outer.is_some() || !self.compat_walk_context_current() {
            return None;
        }
        Some((
            FindOptions {
                allow_teleports: walk.key.2,
                allow_wilderness: walk.key.3,
                allow_bank_fetch: walk.key.4,
                zones: walk.key.5,
                ..Default::default()
            },
            walk.exclusions.clone(),
        ))
    }

    fn compat_walk_is_following(
        &self,
        request_id: u64,
        key: (WorldTile, i32, bool, bool, bool),
        exclusions: &ScriptRouteExclusions,
    ) -> bool {
        if let Some(walk) = self.compat_walk.as_ref() {
            return self.compat_walk_context_current()
                && walk.request_id == request_id
                && (walk.key.0, walk.key.1, walk.key.2, walk.key.3, walk.key.4) == key
                && same_exclusions(walk.exclusions.as_deref(), exclusions);
        }
        self.native_walk.is_none()
            && self.walk_request_id == request_id
            && self.requested_route.is_some_and(|original| {
                (original.0, original.1, original.2, original.3, original.4) == key
            })
            && same_exclusions(self.requested_exclusions.as_deref(), exclusions)
            && (self.has_route() || self.route_work_pending())
    }

    fn retire_compat_walk(&mut self, request_id: u64) -> bool {
        if self.compat_walk_request_id() != Some(request_id) {
            return false;
        }
        self.compat_walk = None;
        true
    }

    fn compat_walk_refusal(
        &self,
    ) -> Option<&Arc<api::prereq_knowledge::RefusalObservation>> {
        let walk = self.compat_walk.as_ref()?;
        if walk.outer.is_none()
            || walk.generation != self.walk_outcome_generation
            || walk.request_id != self.walk_outcome_request_id
        {
            return None;
        }
        match self.native_walk_failure.as_ref()? {
            (request, script::native::WalkEnd::GateRefused(observation))
                if *request == walk.request_id =>
            {
                Some(observation)
            }
            _ => None,
        }
    }

    /// The observation must be recorded before this ownership transfer.
    fn take_compat_walk_handover(
        &mut self,
        here: WorldTile,
    ) -> Option<script::native::WalkHandover> {
        if !self.compat_walk_context_current() {
            return None;
        }
        let walk = self.compat_walk.as_mut()?;
        if walk.generation != self.walk_outcome_generation
            || walk.request_id != self.walk_outcome_request_id
        {
            return None;
        }
        let (request, failure) = self.native_walk_failure.as_ref()?;
        if *request != walk.request_id {
            return None;
        }
        let entry = match failure {
            script::native::WalkEnd::NeedsStep(gates) => {
                script::native::HandoverEntry::NeedsStep(Arc::clone(gates))
            }
            script::native::WalkEnd::GateRefused(observation)
                if observation.fact.observed.run == walk.run =>
            {
                script::native::HandoverEntry::GateRefused(Arc::clone(observation))
            }
            _ => return None,
        };
        let outer = walk.outer.take()?;
        crate::script_runtime::script_walk::owe_walk_guard_off(self);
        self.route_generation = self.route_generation.wrapping_add(1);
        self.route_ticket = None;
        self.pending_route = None;
        self.clear_route();
        self.traveller.clear();
        self.bank_fetch = None;
        self.requested_route = None;
        self.route_quest_evidence = None;
        self.walk_request_id = 0;
        self.native_walk_failure = None;
        self.clear_walk_outcome();
        Some(script::native::WalkHandover { outer, entry, here })
    }

    fn compat_walk_handed_over(&self) -> bool {
        self.compat_walk
            .as_ref()
            .is_some_and(|walk| walk.outer.is_none())
    }

    /// Publish the wrapper's one logical terminal, never an inner native ID.
    fn complete_compat_walk(
        &mut self,
        request_id: u64,
        end: script::native::WalkEnd,
        detail: Option<Arc<str>>,
    ) -> bool {
        if self.compat_walk_request_id() != Some(request_id) {
            return false;
        }
        let walk = self.compat_walk.take().expect("matched compatibility walk");
        crate::script_runtime::script_walk::owe_walk_guard_off(self);
        self.route_generation = self.route_generation.wrapping_add(1);
        self.route_ticket = None;
        self.pending_route = None;
        self.clear_route();
        self.traveller.clear();
        self.bank_fetch = None;
        self.requested_route = None;
        self.native_walk = None;
        self.route_dialogue_prefer = None;
        self.native_walk_failure = None;
        self.route_quest_evidence = None;
        self.walk_request_id = 0;
        let (target, radius, teleports, ..) = walk.key;
        let blocked = matches!(
            &end,
            script::native::WalkEnd::Stalled(stall)
                if stall.why == script::native::WalkStallReason::EndBlocked
        );
        if blocked
            || matches!(
                &end,
                script::native::WalkEnd::Arrived | script::native::WalkEnd::RouteEnded
            )
        {
            self.note_route_end(
                self.route_generation,
                request_id,
                EndedRoute {
                    to: target,
                    radius,
                    allow_teleports: teleports,
                },
                blocked,
            );
        } else {
            self.note_failure(self.route_generation, request_id, target, radius, teleports);
        }
        if end == script::native::WalkEnd::UserInput {
            self.walk_outcome_cancel_reason = script::native::WalkCancelReason::UserInput;
        }
        self.walk_outcome_detail = detail;
        true
    }
    /// Arm request-scoped door-crossing observation after a compat route queues.
    fn arm_door_crossing(&mut self, request_id: u64, enabled: bool) {
        if self.walk_request_id == request_id {
            self.track_door_crossing = enabled && request_id != 0;
        }
    }

    /// Whether the installed route still belongs to the opted-in walk.
    fn tracks_door_crossing(&self) -> bool {
        self.track_door_crossing
            && self.route_request_id != 0
            && self.route_request_id == self.walk_request_id
            && self.native_walk.is_none()
    }

    /// Retain policy only after the host accepted this exact Load request.
    fn retain_compat_walk(
        &mut self,
        request_id: u64,
        mut options: script::native::WalkOptions,
        prereq_allow: script::native::PrereqAllow,
    ) -> bool {
        let (Some(context), Some(key)) = (self.quest_context.as_ref(), self.requested_route) else {
            return false;
        };
        if request_id == 0 || request_id != self.walk_request_id || self.native_walk.is_some() {
            return false;
        }
        if let Some(live) = self.compat_walk.as_ref() {
            return live.request_id == request_id && live.run == context.stamp.run;
        }
        let Ok(radius) = u16::try_from(key.1) else {
            return false;
        };
        let Some(admission) = self.admission.as_deref() else {
            return false;
        };
        options.allow_teleports = script::native::WalkBit::from(Some(key.2));
        options.allow_wilderness = script::native::WalkBit::from(Some(key.3));
        // Only a permission is carried: any all-zone grant (the override or a
        // request) is `Allow`, and the decision re-derives which one it was.
        options.allow_danger_zones = if admission.grants != ZoneExempt::NONE {
            script::native::WalkBit::Allow
        } else {
            script::native::WalkBit::Inherit
        };
        let exclusions = self.requested_exclusions.clone();
        let (avoid, cross) = avoid_and_cross(exclusions.as_deref());
        self.compat_walk = Some(Box::new(CompatWalk {
            run: context.stamp.run,
            request_id,
            generation: self.route_generation,
            key,
            exclusions,
            outer: Some(script::native::OuterWalk {
                identity: script::native::OuterIdentity::Compat { request_id },
                target: key.0,
                radius,
                arrival: self.route_arrival,
                avoid,
                cross,
                options,
                allow_bank_fetch: key.4,
                prereq_allow,
            }),
        }));
        true
    }



}

/// The avoid and cross name lists a compat walk hands its native owner.
type AvoidCross = (Box<[Arc<str>]>, Box<[Arc<str>]>);

/// The avoid and cross lists a compat walk carries to its native owner.
fn avoid_and_cross(
    exclusions: Option<&ScriptRouteExclusions>,
) -> AvoidCross {
    match exclusions {
        None => (Box::default(), Box::default()),
        Some(exclusions) => (
            avoid_catalog_names(&exclusions.avoid_wire),
            exclusions.cross.clone().into_boxed_slice(),
        ),
    }
}

/// Catalog names among the avoid entries; other wire forms carry no name.
fn avoid_catalog_names(avoid_wire: &[script::interact::InspectAvoidWire]) -> Box<[Arc<str>]> {
    avoid_wire
        .iter()
        .filter_map(|entry| match entry {
            script::interact::InspectAvoidWire::Catalog(name) => {
                Some(Arc::<str>::from(name.as_str()))
            }
            _ => None,
        })
        .collect()
}

/// Whether a live walk's exclusions match the request's; no list matches only
/// an empty request.
fn same_exclusions(
    original: Option<&ScriptRouteExclusions>,
    exclusions: &ScriptRouteExclusions,
) -> bool {
    match original {
        None => exclusions.is_empty(),
        Some(original) => {
            original.avoid_wire == exclusions.avoid_wire && original.cross == exclusions.cross
        }
    }
}
