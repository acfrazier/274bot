use super::companion::{pair_companion, PairCompanionKind};
use super::crafting::{pair_fleet_seed, pair_watch_settings};
use super::snapshot::{pair_wear_first_inv, within};
use super::*;

/// DuelArena both actors: bronze scimitar at the challenge anchor, wear it,
/// then shared Start. Counterpart identity is native witness-owned; the
/// trainer defaults include the helper mode's inert empty partner field.
pub(crate) fn duel_arena_scenario() -> Scenario {
    let dest = DUEL_CHALLENGE;
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed Duel bronze scimitar at the challenge anchor before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give bronze_scimitar 1");
                cheat(c, &tele_args(dest.level, dest.x, dest.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: dest.x,
                z: dest.z,
                level: dest.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    steps.push(bank_fletcher_watch(
        "confirm bronze scimitar in pack before Start",
        Proof::Item {
            name: "Bronze scimitar",
            count: 1,
        },
    ));
    steps.push(Step {
        name: "wear the seeded bronze scimitar before Start",
        kind: StepKind::Repeat {
            send: Box::new(|c, snap| {
                pair_wear_first_inv(c, snap);
                true
            }),
        },
        wait: Wait {
            arm: Proof::ItemAtMost {
                name: "Bronze scimitar",
                count: 0,
            },
            budget_ticks: 200,
        },
    });
    steps.push(start_catalog_step());
    Scenario {
        name: "duel_arena",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::Stat { id: 16, min: 0 },
        companions: vec![pair_companion(PairCompanionKind::DuelPeer)],
        settings: pair_watch_settings("duel_arena", "Duel Arena Combat Trainer"),
    }
}

/// The six Duel Arena fight pens as `(min_x, max_x, min_z, max_z)`, level 0:
/// the frozen `api/duel/Duel.ts` `DUEL_FIGHT_ARENAS`.
pub(super) const DUEL_FIGHT_PENS: [(i32, i32, i32, i32); 6] = [
    (3333, 3357, 3244, 3258),
    (3364, 3388, 3225, 3239),
    (3333, 3357, 3206, 3220),
    (3364, 3388, 3244, 3258),
    (3333, 3357, 3225, 3239),
    (3364, 3388, 3206, 3220),
];

/// The frozen `DuelArenaLogic.ts` `DUEL_ZONE`: the arena and its lobby.
const DUEL_ZONE: (i32, i32, i32, i32) = (3328, 3393, 3203, 3325);

/// One slot's completed-duel witness, from its own snapshots alone: it stood
/// in a fight pen and was later seen back in the arena's lobby. The server
/// sends both fighters to the lobby when a duel ends, so this is the same
/// transition the card counts as a finished duel, and it needs a real
/// counterpart: a lone slot never enters a pen.
#[derive(Default)]
pub(crate) struct DuelRoundTrip {
    fought: bool,
}

impl DuelRoundTrip {
    pub(crate) fn observe_detailed(&mut self, snap: &GameSnapshot) -> Result<(), String> {
        if !snap.ingame() || snap.scene_state() != 2 {
            return Err("duel_round_trip: requires ingame && scene_state == 2".into());
        }
        let Some((x, z, level)) = snap.tile() else {
            return Err("duel_round_trip: player tile is unobserved".into());
        };
        if level != 0 {
            return Err(format!(
                "duel_round_trip: expected level 0, observed {level}"
            ));
        }
        if DUEL_FIGHT_PENS.iter().any(|pen| within(*pen, x, z)) {
            self.fought = true;
            return Err(format!(
                "duel_round_trip: in duel fight pen at ({x},{z}), waiting for lobby return"
            ));
        }
        if self.fought && within(DUEL_ZONE, x, z) {
            Ok(())
        } else if !self.fought {
            Err(format!(
                "duel_round_trip: fight pen not yet entered (at ({x},{z}))"
            ))
        } else {
            Err(format!(
                "duel_round_trip: outside duel zone at ({x},{z}) after fight"
            ))
        }
    }
}

/// Fleet qualification for the frozen DuelArena card: after Start, this slot
/// must finish one duel against another fleet member. The slots pair among
/// themselves; nothing here spawns or changes the world. The witness holds
/// per-slot state, so build one step per slot.
pub fn duel_arena_completed_duel_step(budget_ticks: u32) -> Step {
    let gate = crate::named_predicates::NamedPredicateGate::bind(
        "duel_round_trip",
        crate::named_predicates::NamedPredicateParams::DuelRoundTrip(
            crate::named_predicates::DuelRoundTripHandle::new(),
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("duel_round_trip gate binds");
    Step {
        name: "watch this slot finish a duel with another fleet member",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_DUEL_ROUND_TRIP,
            ready: Box::new(move |snap| {
                gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks,
        },
    }
}
