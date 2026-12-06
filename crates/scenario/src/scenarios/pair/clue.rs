use super::companion::{pair_companion_hook, PairCompanionKind, PairCompanionSlot};
use super::crafting::pair_fleet_seed;
use super::duel::DUEL_FIGHT_PENS;
use super::snapshot::{
    pair_bank_id, pair_effective_stat, pair_inv_id, pair_local_name, pair_near, pair_varp,
    same_player, within,
};
use super::*;

#[derive(Default)]
struct ClueSlotWitness {
    name: Option<String>,
    initial_inv: Vec<(i32, i32)>,
    hp_baseline: Option<i32>,
    hp_unchanged: bool,
    saw_peer: bool,
    lobby: bool,
    offer: bool,
    confirm: bool,
    pen: bool,
    casket: bool,
    clue_consumed: bool,
    forfeit_yes: bool,
    win: bool,
    returned: bool,
}

/// The clue solver's reward-bank record, in the snapshot ticks of the host log
/// (`seat-page tick=`, `native-packet ... tick=`), so each field lines up with
/// the host's receipts. The reward ids are the pack's new items when the casket
/// opened; every other id of the solver's initial pack is its equipment.
/// Read-only reporting state: no witness latch reads it.
#[derive(Default)]
struct ClueBankRecord {
    /// The bank counts of the watched ids at the previous loaded observation.
    banked: Vec<(i32, i32)>,
    baselined: bool,
    bank_opened: Option<u32>,
    reward_first: Option<u32>,
    reward_last: Option<u32>,
    reward_rises: u32,
    equipment_first: Option<u32>,
    equipment_last: Option<u32>,
    equipment_rises: u32,
    /// The first observation of the bank closed after a reward deposit.
    closed: Option<u32>,
    /// The first tick of the trailing status wait.
    status_from: Option<u32>,
}

impl ClueBankRecord {
    /// One observation of the solver at `tick`: `open` is whether a bank modal
    /// is up, `bank` reads the open and loaded bank's count of an id (`None`:
    /// no loaded bank).
    fn observe(
        &mut self,
        tick: u32,
        open: bool,
        bank: Option<&dyn Fn(i32) -> i32>,
        reward_ids: &[i32],
        initial: &[(i32, i32)],
    ) {
        if let Some(bank) = bank {
            self.bank_opened.get_or_insert(tick);
            let equipment = initial.iter().map(|(id, _)| *id);
            let watched: Vec<i32> = reward_ids
                .iter()
                .copied()
                .chain(equipment.filter(|id| !reward_ids.contains(id)))
                .collect();
            for id in watched {
                clue_bank_record_id(self, id, tick, bank, reward_ids);
            }
            self.baselined = true;
        }
        if !open && self.reward_first.is_some() {
            self.closed.get_or_insert(tick);
        }
    }

    /// The trailing status wait: `true` once `ticks` observed ticks have
    /// passed since its first call. It starts when the oracle's own close
    /// step has ended, so it counts from the observed close and needs no
    /// latch of the record to be set.
    fn status_wait_done(&mut self, tick: u32, ticks: u32) -> bool {
        let from = *self.status_from.get_or_insert(tick);
        tick >= from + ticks
    }

    fn summary(&self, reward_ids: &[i32]) -> String {
        format!(
            "clue bank record (snapshot ticks): reward_ids={reward_ids:?} bank_opened={} \
             reward_deposit first={} last={} rises={} equipment_deposit first={} last={} \
             rises={} bank_closed={}",
            clue_tick_label(self.bank_opened),
            clue_tick_label(self.reward_first),
            clue_tick_label(self.reward_last),
            self.reward_rises,
            clue_tick_label(self.equipment_first),
            clue_tick_label(self.equipment_last),
            self.equipment_rises,
            clue_tick_label(self.closed),
        )
    }
}

/// One watched id's bank count: refresh the record, then count a rise as a
/// reward or equipment deposit. The first loaded observation is the
/// baseline, never a deposit: a bank may hold older stock.
fn clue_bank_record_id(
    record: &mut ClueBankRecord,
    id: i32,
    tick: u32,
    bank: &dyn Fn(i32) -> i32,
    reward_ids: &[i32],
) {
    let now = bank(id);
    let before = record
        .banked
        .iter()
        .find(|(seen, _)| *seen == id)
        .map(|(_, count)| *count);
    match record.banked.iter_mut().find(|(seen, _)| *seen == id) {
        Some((_, count)) => *count = now,
        None => record.banked.push((id, now)),
    }
    if !record.baselined || before.is_none_or(|before| now <= before) {
        return;
    }
    if reward_ids.contains(&id) {
        record.reward_first.get_or_insert(tick);
        record.reward_last = Some(tick);
        record.reward_rises += 1;
    } else {
        record.equipment_first.get_or_insert(tick);
        record.equipment_last = Some(tick);
        record.equipment_rises += 1;
    }
}

fn clue_tick_label(tick: Option<u32>) -> String {
    match tick {
        Some(tick) => tick.to_string(),
        None => "none".to_string(),
    }
}

#[derive(Default)]
pub(crate) struct ClueFleetWitness {
    started: bool,
    slots: [ClueSlotWitness; 2],
    reward_ids: Vec<i32>,
    reward_banked: bool,
    bank: ClueBankRecord,
}

impl ClueFleetWitness {
    pub(crate) fn start(&mut self) {
        self.started = true;
    }

    pub(crate) fn observe(&mut self, slot_index: usize, snap: &GameSnapshot) {
        if !self.started || !snap.ingame() || snap.scene_state() != 2 {
            return;
        }
        // The counterpart by its own name, not any named player nearby.
        let saw_peer = self.slots[1 - slot_index]
            .name
            .as_deref()
            .is_some_and(|peer| clue_peer_in_view(snap, peer));
        {
            let slot = &mut self.slots[slot_index];
            clue_slot_identity(slot, snap);
            clue_slot_latches(slot, snap, saw_peer);
        }
        if slot_index == 0 {
            clue_solver_rewards(self, snap);
            clue_solver_bank_record(self, snap);
        }
    }

    /// The solver's bank record for the receipt (deferred-acceptance item 7
    /// of the native seat answer wake): read-only, never a gate.
    pub(crate) fn terminal_summary(&self) -> String {
        self.bank.summary(&self.reward_ids)
    }

    pub(crate) fn status_wait_done(&mut self, tick: u32, ticks: u32) -> bool {
        self.bank.status_wait_done(tick, ticks)
    }

    pub(crate) fn identities_ready(&self) -> bool {
        let names = self
            .slots
            .iter()
            .filter_map(|slot| slot.name.as_deref())
            .collect::<Vec<_>>();
        names.len() == 2 && names[0] != names[1] && self.slots.iter().all(|slot| slot.saw_peer)
    }

    pub(crate) fn handshake_complete(&self) -> bool {
        self.identities_ready()
            && self
                .slots
                .iter()
                .all(|slot| slot.lobby && slot.offer && slot.confirm && slot.pen)
    }

    pub(crate) fn trail_complete(&self) -> bool {
        let solver = &self.slots[0];
        solver.casket
            && solver.clue_consumed
            && solver.forfeit_yes
            && solver.returned
            && !self.reward_ids.is_empty()
            && self.slots[1].win
            && self.slots[1].returned
    }

    pub(crate) fn complete(&self) -> bool {
        self.handshake_complete()
            && self.trail_complete()
            && self.reward_banked
            && self.slots.iter().all(|slot| slot.hp_unchanged)
    }
}

/// The counterpart is in view by its own name, not any named player
/// nearby.
fn clue_peer_in_view(snap: &GameSnapshot, peer: &str) -> bool {
    snap.players()
        .iter()
        .any(|player| match player.actor.name.as_deref() {
            Some(name) => same_player(name, peer),
            None => false,
        })
}

/// First-observation identity capture: name, initial pack and the
/// hitpoints baseline.
fn clue_slot_identity(slot: &mut ClueSlotWitness, snap: &GameSnapshot) {
    if slot.name.is_none() {
        slot.name = pair_local_name(snap).map(str::to_owned);
        slot.initial_inv = snap.inv().to_vec();
        slot.hp_baseline = Some(pair_effective_stat(snap, 3));
        slot.hp_unchanged = true;
    }
}

/// The per-slot duel handshake and trail latches, in their original
/// order.
fn clue_slot_latches(slot: &mut ClueSlotWitness, snap: &GameSnapshot, saw_peer: bool) {
    if let Some(baseline) = slot.hp_baseline {
        slot.hp_unchanged &= pair_effective_stat(snap, 3) == baseline;
    }
    slot.saw_peer |= saw_peer;
    slot.lobby |= pair_near(snap, DUEL_CHALLENGE, 8);
    let exact_obstacles = pair_varp(snap, 286) == Some(1024);
    slot.offer |= snap.modals().main == 6575
        && exact_obstacles
        && snap.widgets().iter().any(|widget| {
            widget.component_id == 6671
                && match widget.text.as_deref() {
                    Some(text) => !text.trim().is_empty(),
                    None => false,
                }
        });
    slot.confirm |= snap.modals().main == 6412 && exact_obstacles;
    // 289 duelarena.dbrow:7-11 lets the server choose any obstacle pen
    // and any square in it; a radius around the first pen misses its edge.
    let in_pen = snap
        .tile()
        .is_some_and(|(x, z, level)| clue_in_duel_pen(x, z, level));
    slot.pen |= in_pen;
    slot.casket |= pair_inv_id(snap, 3555) > 0;
    slot.clue_consumed |= slot.casket && pair_inv_id(snap, 3554) == 0;
    slot.forfeit_yes |= snap
        .chat_options()
        .iter()
        .any(|option| option.text.trim().eq_ignore_ascii_case("yes"));
    slot.win |= snap.modals().main == 6733;
    slot.returned |= slot.pen && !in_pen && pair_inv_id(snap, 3554) == 0;
}

fn clue_in_duel_pen(x: i32, z: i32, level: i32) -> bool {
    level == 0 && DUEL_FIGHT_PENS[3..].iter().any(|pen| within(*pen, x, z))
}

/// The solver's new-item reward tracking once the casket is open.
fn clue_solver_rewards(fleet: &mut ClueFleetWitness, snap: &GameSnapshot) {
    let slot = &fleet.slots[0];
    if slot.casket && pair_inv_id(snap, 3555) == 0 {
        for (id, count) in snap.inv() {
            let initial = slot
                .initial_inv
                .iter()
                .filter(|(initial_id, _)| initial_id == id)
                .map(|(_, initial_count)| *initial_count)
                .sum::<i32>();
            if *count > initial && !fleet.reward_ids.contains(id) {
                fleet.reward_ids.push(*id);
            }
        }
    }
    if snap.bank_component_id() >= 0 && snap.bank_loaded() {
        fleet.reward_banked |= fleet
            .reward_ids
            .iter()
            .any(|id| pair_bank_id(snap, *id) > 0);
    }
}

/// The solver's reward-bank record observation.
fn clue_solver_bank_record(fleet: &mut ClueFleetWitness, snap: &GameSnapshot) {
    let in_bank = |id| pair_bank_id(snap, id);
    let open = snap.bank_component_id() >= 0;
    let bank_loaded = open && snap.bank_loaded();
    fleet.bank.observe(
        snap.tick(),
        open,
        bank_loaded.then_some(&in_bank as &dyn Fn(i32) -> i32),
        &fleet.reward_ids,
        &fleet.slots[0].initial_inv,
    );
}

/// ClueSolver carries a `loadout` setting and Start refuses when it
/// cannot select a row. The cell seeds fifteen Sharks in the solver's
/// pack, so the posted fixture row names that same food; both fleet
/// slots receive the row at Start.
const CLUE_DUEL_FIXTURE_LOADOUTS: &[FixtureLoadout] = &[FixtureLoadout {
    name: "Scenario Clue food",
    carry: &[("Shark", 15)],
}];

/// Two-account clue 3554 gold: the solver and dedicated Duel helper start
/// together, complete the no-stakes handshake, obtain/open the casket, and
/// return through a fresh bank before closing it.
pub(crate) fn clue_duel_3554_scenario() -> Scenario {
    let witness = Arc::new(Mutex::new(ClueFleetWitness::default()));
    let prep_barrier = PairPrepBarrier::new(1);
    let mut steps = script_live_seed_steps();
    steps.push(clue_duel_seed_step());
    steps.push(clue_duel_prep_gate_step(&prep_barrier));
    steps.push(start_catalog_step());
    let witness_handle =
        crate::named_predicates::ClueFleetWitnessHandle::from_arc(Arc::clone(&witness));
    steps.extend(clue_duel_witness_gate_steps(&witness_handle, &witness));
    steps.push(clue_duel_close_step(&witness));
    steps.push(clue_duel_status_step(witness_handle, &witness));
    Scenario {
        name: "clue_duel_3554",
        seed: pair_fleet_seed(),
        steps,
        proof: Proof::BankClosed,
        companions: vec![clue_witness_companion(witness, prep_barrier)],
        settings: ScenarioSettings {
            full_rate: true,
            only_render_selected: false,
            require_mainland_base: true,
            deadline: Duration::from_secs(360),
            start_script: Some("ClueSolver"),
            fleet_start: Some(FleetStart::ClueDuel),
            script_settings_inject: Some(&[
                ScriptSettingInject {
                    id: "useTeleports",
                    value: ScriptInjectValue::Bool(false),
                },
                ScriptSettingInject {
                    id: "restorePrayer",
                    value: ScriptInjectValue::Bool(false),
                },
            ]),
            fixture_loadouts: Some(CLUE_DUEL_FIXTURE_LOADOUTS),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// The four ClueFleetWitness gates for the clue duel: identities, handshake,
/// trail, and reward-banked.
fn clue_duel_witness_gate_steps(
    handle: &crate::named_predicates::ClueFleetWitnessHandle,
    witness: &Arc<Mutex<ClueFleetWitness>>,
) -> Vec<Step> {
    vec![
        clue_witness_await_step(
            handle,
            ClueWitnessGateSpec {
                gate_name: "clue_duel_identities",
                step_name: "begin two-slot clue-duel witness after Start",
                evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_IDENTITIES,
                budget_ticks: 300,
                expect_msg: "clue_duel_identities gate binds",
            },
            None,
        ),
        clue_witness_await_step(
            handle,
            ClueWitnessGateSpec {
                gate_name: "clue_duel_handshake",
                step_name: "observe both no-stake exact-rule duel handshakes and pen entry",
                evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_HANDSHAKE,
                budget_ticks: 900,
                expect_msg: "clue_duel_handshake gate binds",
            },
            None,
        ),
        clue_witness_await_step(
            handle,
            ClueWitnessGateSpec {
                gate_name: "clue_duel_trail",
                step_name: "observe dig, casket, forfeit, helper reset, and reward",
                evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_TRAIL,
                budget_ticks: 900,
                expect_msg: "clue_duel_trail gate binds",
            },
            None,
        ),
        clue_witness_await_step(
            handle,
            ClueWitnessGateSpec {
                gate_name: "clue_duel_reward_banked",
                step_name: "observe new reward in a fresh bank with both HP totals unchanged",
                evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_REWARD_BANKED,
                budget_ticks: 900,
                expect_msg: "clue_duel_reward_banked gate binds",
            },
            clue_terminal_summary(witness),
        ),
    ]
}

/// The close step sends nothing to the game. It is a `Repeat` so that the
/// solver's pack and bank are still observed once per game tick until the
/// bank closes; the arm and the 120-tick budget are the oracle's own.
fn clue_duel_close_step(witness: &Arc<Mutex<ClueFleetWitness>>) -> Step {
    let close_witness = Arc::clone(witness);
    Step {
        name: "watch ClueSolver close the reward bank",
        kind: StepKind::Repeat {
            send: Box::new(move |_, snap| {
                close_witness
                    .lock()
                    .expect("clue witness mutex")
                    .observe(0, snap);
                true
            }),
        },
        wait: Wait {
            arm: Proof::BankClosed,
            budget_ticks: 120,
        },
    }
}

/// Contract item 7 asks for ClueSolver's next status after the close. The
/// script moves on in the game tick that follows the close, so the run
/// observes three more game ticks (the host log prints the status the
/// script paints). It gates nothing: the oracle is the close above.
fn clue_duel_status_step(
    handle: crate::named_predicates::ClueFleetWitnessHandle,
    witness: &Arc<Mutex<ClueFleetWitness>>,
) -> Step {
    let status_gate = crate::named_predicates::NamedPredicateGate::bind(
        "clue_duel_status_settled",
        crate::named_predicates::NamedPredicateParams::ClueDuelStatusSettled(
            crate::named_predicates::ClueDuelStatusSettledParams::with_default_ticks(handle),
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("clue_duel_status_settled gate binds");
    Step {
        name: "observe ClueSolver's next status after the bank closes",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_DUEL_STATUS_SETTLED,
            ready: Box::new(move |snap| {
                status_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: clue_terminal_summary(witness),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 30,
        },
    }
}

/// Seed the solver's hard clue 3554 kit at the Duel Arena.
fn clue_duel_seed_step() -> Step {
    Step {
        name: "seed hard clue 3554 kit at the Duel Arena",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                cheat(c, "~clearinv");
                for skill in ["attack", "strength", "defence", "hitpoints", "prayer"] {
                    cheat(c, &format!("setstat {skill} 99"));
                }
                cheat(c, "setvar zanaris 6");
                cheat(c, "setvar trail_status 133");
                for item in [
                    "trail_clue_hard_sextant028 1",
                    "trail_sextant 1",
                    "trail_watch 1",
                    "trail_chart 1",
                    "spade 1",
                    "dragon_dagger_p 1",
                    "4dose2antipoison 1",
                    "shark 15",
                    "coins 1000",
                ] {
                    cheat(c, &format!("give {item}"));
                }
                cheat(
                    c,
                    &tele_args(DUEL_CHALLENGE.level, DUEL_CHALLENGE.x, DUEL_CHALLENGE.z),
                );
                true
            }),
        },
        wait: Wait {
            arm: Proof::ItemId { id: 3554, count: 1 },
            budget_ticks: 240,
        },
    }
}

/// Bind the companions-prepared gate and wait for the clue helper fixture.
fn clue_duel_prep_gate_step(prep_barrier: &PairPrepBarrier) -> Step {
    let clue_prep_gate = crate::named_predicates::NamedPredicateGate::bind(
        "companions_prepared",
        crate::named_predicates::NamedPredicateParams::CompanionsPrepared(
            crate::named_predicates::CompanionsPreparedParams {
                evidence: std::borrow::Cow::Borrowed(
                    crate::named_predicates::EVIDENCE_CLUE_COMPANIONS_PREPARED,
                ),
                barrier: prep_barrier.clone(),
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("companions_prepared gate binds");
    Step {
        name: "wait for the clue helper fixture before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_CLUE_COMPANIONS_PREPARED,
            ready: Box::new(move |snap| {
                clue_prep_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 600,
        },
    }
}

/// One clue-witness gate bind plus its Await step, shared by the
/// identities, handshake, trail and reward-banked gates.
struct ClueWitnessGateSpec {
    gate_name: &'static str,
    step_name: &'static str,
    evidence: &'static str,
    budget_ticks: u32,
    expect_msg: &'static str,
}

fn clue_witness_await_step(
    handle: &crate::named_predicates::ClueFleetWitnessHandle,
    spec: ClueWitnessGateSpec,
    summary: Option<Box<dyn Fn() -> String + Send + Sync>>,
) -> Step {
    let gate = crate::named_predicates::NamedPredicateGate::bind(
        spec.gate_name,
        crate::named_predicates::NamedPredicateParams::ClueWitness(handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect(spec.expect_msg);
    Step {
        name: spec.step_name,
        kind: StepKind::Await {
            evidence: spec.evidence,
            ready: Box::new(move |snap| {
                gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: spec.budget_ticks,
        },
    }
}

fn clue_witness_companion(
    witness: Arc<Mutex<ClueFleetWitness>>,
    prep_barrier: PairPrepBarrier,
) -> Companion {
    Companion {
        profile: 1,
        per_frame: {
            let mut slot = PairCompanionSlot::new(PairCompanionKind::ClueHelper);
            slot.clue_witness = Some(witness);
            slot.prep_barrier = Some(prep_barrier);
            pair_companion_hook(slot)
        },
    }
}

/// The clue witness step's read-only terminal summary: the solver's reward
/// deposits and equipment deposits in snapshot ticks, read at terminal time
/// only, on a pass and on a failure alike.
fn clue_terminal_summary(
    witness: &Arc<Mutex<ClueFleetWitness>>,
) -> Option<Box<dyn Fn() -> String + Send + Sync>> {
    let witness = Arc::clone(witness);
    Some(Box::new(move || {
        witness
            .lock()
            .expect("clue witness mutex")
            .terminal_summary()
    }))
}
