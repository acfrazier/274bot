use crate::*;
use client::io::ClientRevision;

const COURTYARD_SOUTH: WorldTile = WorldTile {
    x: 3220,
    z: 3216,
    level: 0,
};
const AT_COURTYARD_SOUTH: Proof = Proof::ArrivedNear {
    x: COURTYARD_SOUTH.x,
    z: COURTYARD_SOUTH.z,
    level: COURTYARD_SOUTH.level,
    radius: 0,
};
const HANS_ID: usize = 0;
// Match shop_buyout_open_npc_bank: let the server's NPC approach run before
// retrying Talk-to against the NPC's current observation.
const HANS_TALK_APPROACH_TICKS: u32 = 24;

/// Qualify the selected 377 client without a whole-world route or game-data
/// operation: observe the mainland landing, walk four to six courtyard tiles,
/// then talk to the live NPC whose selected-cache type is Hans (0).
///
/// The existing mainland seed owns the teleport. Its landing is not counted as
/// the walk, and an already-open dialogue cannot satisfy the fresh NPC step.
pub(crate) fn client_377_scenario() -> Scenario {
    let landing_gate = crate::named_predicates::NamedPredicateGate::bind(
        "revision_landing_idle",
        crate::named_predicates::NamedPredicateParams::RevisionLandingIdle(
            crate::named_predicates::RevisionLandingIdleParams {
                expected_revision: ClientRevision::R377,
                accepted_tiles: vec![
                    WorldTile {
                        x: 3220,
                        z: 3220,
                        level: 0,
                    },
                    WorldTile {
                        x: 3220,
                        z: 3222,
                        level: 0,
                    },
                ],
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("revision_landing_idle gate binds");
    let talked = std::sync::Mutex::new(None::<u32>);
    Scenario {
        name: "client_377",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "observe the 377 mainland landing with no dialogue",
                kind: StepKind::Perform {
                    send: Box::new(move |client, snapshot| {
                        landing_gate.check(
                            crate::named_predicates::PredicateContext::with_revision(
                                snapshot,
                                client.revision(),
                            ),
                        )
                    }),
                },
                wait: Wait {
                    arm: Proof::NoActiveContinue,
                    budget_ticks: 5,
                },
            },
            Step {
                name: "capture the selected 377 scene",
                kind: StepKind::Shot {
                    label: "scene2_377",
                },
                wait: Wait {
                    arm: Proof::IngameScene2,
                    budget_ticks: 5,
                },
            },
            Step {
                name: "walk directly south inside the loaded courtyard",
                kind: StepKind::Perform {
                    send: Box::new(|client, snapshot| {
                        matches!(
                            Interactions::new(snapshot, client).walk(COURTYARD_SOUTH),
                            SendResult::Sent { .. }
                        )
                    }),
                },
                wait: Wait {
                    arm: AT_COURTYARD_SOUTH,
                    budget_ticks: 30,
                },
            },
            Step {
                name: "capture the observed direct-walk destination",
                kind: StepKind::Shot {
                    label: "direct_walk_377",
                },
                wait: Wait {
                    arm: AT_COURTYARD_SOUTH,
                    budget_ticks: 5,
                },
            },
            Step {
                name: "talk to the selected-cache Hans NPC by numeric type",
                kind: StepKind::Repeat {
                    send: Box::new(move |client, snapshot| {
                        let Ok(mut talked) = talked.lock() else {
                            return false;
                        };
                        if !Proof::NoActiveContinue.check(snapshot, None) {
                            return talked.is_some();
                        }
                        if talked.is_some_and(|tick| {
                            snapshot.tick().saturating_sub(tick) <= HANS_TALK_APPROACH_TICKS
                        }) {
                            return true;
                        }
                        let Some((x, z, level)) = snapshot.tile() else {
                            return true;
                        };
                        let here = WorldTile { x, z, level };
                        let Some(npc) = snapshot
                            .npcs()
                            .iter()
                            .filter_map(|npc| {
                                let distance = api::query::chebyshev_to(here, npc.network);
                                (npc.r#type == Some(HANS_ID)
                                    && npc.network.level == COURTYARD_SOUTH.level
                                    && distance <= 16)
                                    .then_some((npc, distance))
                            })
                            .min_by_key(|(_, distance)| *distance)
                            .map(|(npc, _)| npc)
                        else {
                            return true;
                        };
                        match Interactions::new(snapshot, client)
                            .interact(OpTarget::Npc(npc), ActionSpec::Label("Talk-to".into()))
                        {
                            SendResult::Sent { .. } => {
                                *talked = Some(snapshot.tick());
                                true
                            }
                            SendResult::Refused {
                                reason:
                                    SendReason::SceneUnavailable
                                    | SendReason::OffScene
                                    | SendReason::StaleTarget,
                                ..
                            } => true,
                            SendResult::Refused { .. } => false,
                        }
                    }),
                },
                wait: Wait {
                    arm: Proof::ActiveContinue,
                    budget_ticks: SCRIPT_GOLD_WATCH_TICKS,
                },
            },
            Step {
                name: "capture the fresh Hans dialogue",
                kind: StepKind::Shot {
                    label: "hans_dialogue_377",
                },
                wait: Wait {
                    arm: Proof::ActiveContinue,
                    budget_ticks: 5,
                },
            },
        ],
        proof: Proof::ActiveContinue,
        companions: vec![],
        settings: ScenarioSettings {
            capture: true,
            full_rate: true,
            require_mainland_base: true,
            terminal_shot: Some("client_377"),
            ..Default::default()
        },
    }
}
