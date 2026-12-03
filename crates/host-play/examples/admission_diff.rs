//! Compare held admission and the WF candidate on the revision-289 pack in BOT_NAV_PACK.
use std::{path::PathBuf, sync::Arc, time::Instant};

use api::{
    condition::PoisonState, game_data::SelectedGameData, named_banks::BankPreferences, WorldTile,
};
use host_play::{
    admission::{self, Admission, RiskInput, WalkAllow, WalkRefusal},
    DangerDecision, DangerLevel, NET_AVAILABLE,
};
use nav_planner::{
    producer,
    router::{
        find_first_with, find_with_avoid_bounded, FindOptions, Leg, Route, RouteError, SearchEnv,
    },
    world::NavWorld,
    world_state::WorldState,
};
use script::combat::{
    guard::shared_tables,
    risk::{FireCandidate, RouteAssessment, SupplyNeed, Verdict, FIRE_WORK_BUDGET},
    tables::{CombatStat, FoodFact},
    CombatTables,
};

const INVENTORY_SLOTS: u8 = 28;
const CELL_FOOD_CAP: u8 = INVENTORY_SLOTS - 1;
// Match the bounded revision-289 query census, not a diagnosis or a retry.
const OD_SETTLES: usize = 400_000;
const RESET: WorldTile = tile(2712, 3707);
const SEERS: WorldTile = tile(2725, 3491);
const ROAD: WorldTile = tile(2668, 3660);

const fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

#[derive(Clone, Copy)]
struct Query {
    label: &'static str,
    from: WorldTile,
    // Q1 searches the bank candidates together in one First query.
    to: Option<WorldTile>,
}

impl Query {
    const fn od(label: &'static str, from: WorldTile, to: WorldTile) -> Self {
        Self {
            label,
            from,
            to: Some(to),
        }
    }
}

const QUERIES: [Query; 11] = [
    Query {
        label: "Q1",
        from: RESET,
        to: None,
    },
    Query::od("Q2", RESET, SEERS),
    Query::od("Q3", tile(2704, 3726), SEERS),
    Query::od("Q4", tile(2701, 3719), SEERS),
    Query::od("Q5", tile(2717, 3720), SEERS),
    Query::od("Q6", tile(2710, 3717), SEERS),
    Query::od("Q7", tile(2713, 3727), SEERS),
    Query::od("Q8", SEERS, tile(2710, 3720)),
    Query::od("Q9", ROAD, SEERS),
    Query::od("Q10", tile(2895, 3435), ROAD),
    Query::od("Q11", tile(2612, 3092), tile(2580, 9501)),
];

#[derive(Clone, Copy)]
struct Loadout {
    name: &'static str,
    hp: u8,
    prayer: u8,
    melee: i32,
    food: u8,
    // The replacement cell wears the scimitar and reserves one inventory slot.
    replacement: bool,
}

impl Loadout {
    fn state(self, data: &SelectedGameData) -> Result<WorldState, Box<dyn std::error::Error>> {
        let mut state = WorldState {
            combat_level: Some(36),
            map_members: true,
            inventory_ready: true,
            equipment_ready: true,
            // Match the census's noncombat transport unlocks. Do not carry its
            // spare coins/key: the replacement profile needs 27 legal food slots.
            stats: (7..21).map(|skill| (skill, 99)).collect(),
            quests: [
                "Prince Ali Rescue",
                "Rune Mysteries",
                "Lost City",
                "Shilo Village",
                "Tree Gnome Village",
                "The Grand Tree",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            ..WorldState::empty()
        };
        for (stat, value) in [
            (CombatStat::Attack, self.melee),
            (CombatStat::Strength, self.melee),
            (CombatStat::Defence, 1),
            (CombatStat::Hitpoints, i32::from(self.hp)),
            (CombatStat::Prayer, i32::from(self.prayer)),
            (CombatStat::Magic, 1),
            (CombatStat::Ranged, 1),
        ] {
            state.stats.insert(stat as i32, value);
        }
        if self.replacement {
            let sapphire = data
                .item_by_alias("uncut_sapphire")
                .filter(|item| !item.stackable)
                .ok_or("missing nonstackable uncut sapphire")?;
            let scimitar = data
                .item_by_alias("adamant_scimitar")
                .ok_or("missing adamant scimitar")?;
            state.inv.insert(sapphire.id, 1);
            state.worn.insert(scimitar.id);
        }
        Ok(state)
    }
}

// The low melee stats at full HP and Prayer keep the historical combat level
// 36 without describing a character the game cannot represent.
const FULL: Loadout = Loadout {
    name: "full",
    hp: 99,
    prayer: 43,
    melee: 9,
    food: 10,
    replacement: false,
};
const REPLACEMENT: Loadout = Loadout {
    name: "replacement",
    hp: 40,
    prayer: 1,
    melee: 40,
    food: 0,
    replacement: true,
};

#[derive(Clone, Copy)]
enum Mode {
    HeldNever,
    HeldMiddle,
    Always,
    ActiveNever,
    ActiveMiddle,
    RequestedNever,
    RequestedMiddle,
}

impl Mode {
    const ALL: [Self; 7] = [
        Self::HeldNever,
        Self::HeldMiddle,
        Self::Always,
        Self::ActiveNever,
        Self::ActiveMiddle,
        Self::RequestedNever,
        Self::RequestedMiddle,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::HeldNever => "held Never",
            Self::HeldMiddle => "held WhenSurvivable",
            Self::Always => "Always",
            Self::ActiveNever => "active Never",
            Self::ActiveMiddle => "active WhenSurvivable",
            Self::RequestedNever => "requested Never (part 1)",
            Self::RequestedMiddle => "requested WhenSurvivable (part 1)",
        }
    }

    fn decision(self) -> DangerDecision {
        use DangerLevel::{Always, Never, WhenSurvivable};
        let (level, net, request) = match self {
            Self::HeldNever => (Never, false, false),
            Self::HeldMiddle => (WhenSurvivable, false, false),
            Self::Always => (Always, false, false),
            Self::ActiveNever => (Never, true, false),
            Self::ActiveMiddle => (WhenSurvivable, true, false),
            Self::RequestedNever => (Never, false, true),
            Self::RequestedMiddle => (WhenSurvivable, false, true),
        };
        level.decide_with_net(Default::default(), Default::default(), request, net)
    }

    fn wf_lane(self) -> Option<usize> {
        match self {
            Self::ActiveNever | Self::ActiveMiddle => Some(0),
            Self::RequestedNever | Self::RequestedMiddle => Some(1),
            _ => None,
        }
    }
}

struct Rated {
    route: Route,
    assessment: Arc<RouteAssessment>,
    refusal: Option<WalkRefusal>,
}

impl Rated {
    fn survivable(&self) -> bool {
        self.refusal.is_none() && self.assessment.verdict == Verdict::Survivable
    }
}

type Observation = Result<Rated, RouteError>;

struct Probe<'a> {
    world: &'a NavWorld,
    combat: &'a CombatTables,
    bank_targets: &'a [WorldTile],
    lobster: FoodFact,
}

impl Probe<'_> {
    fn search(
        &self,
        query: Query,
        state: &WorldState,
        decision: DangerDecision,
    ) -> Result<Route, RouteError> {
        let world = self.world;
        let opts = FindOptions {
            zones: decision.zones(),
            ..FindOptions::default()
        };
        match query.to {
            Some(to) => find_with_avoid_bounded(
                SearchEnv {
                    collision: &world.collision,
                    graph: &world.graph,
                    state,
                    avoid: &[],
                },
                query.from,
                to,
                opts,
                OD_SETTLES,
            ),
            None => find_first_with(
                &world.collision,
                &world.graph,
                query.from,
                self.bank_targets,
                opts,
                state,
            )
            .into_route(),
        }
    }

    fn rate(
        &self,
        query: Query,
        loadout: Loadout,
        state: &WorldState,
        decision: DangerDecision,
        route: &Route,
    ) -> (Arc<RouteAssessment>, Option<WalkRefusal>) {
        let food = state.inv.get(&self.lobster.item_id).copied().unwrap_or(0) as u8;
        // Both carried item types are nonstackable in the selected data.
        let used: i32 = state.inv.values().sum();
        let mut input = RiskInput::default();
        input.pos = query.from;
        input.hp = loadout.hp;
        input.hp_max = loadout.hp;
        input.prayer = loadout.prayer;
        input.prayer_base = loadout.prayer;
        input.defence = 1;
        if let Some(bonus) = state
            .worn
            .iter()
            .next()
            .and_then(|&id| self.combat.selected().item_combat_bonus(id))
        {
            input.worn_defence = [
                bonus.stabdefence,
                bonus.slashdefence,
                bonus.crushdefence,
                bonus.rangedefence,
            ];
        }
        input.combat = Some(36);
        input.poison = PoisonState::Clear;
        input.free_slots = INVENTORY_SLOTS - used as u8;
        if food != 0 {
            input.food_ids[0] = self.lobster.item_id;
            input.food_counts[0] = food;
            input.food_len = 1;
        }
        input.set_map_members(true);
        input.set_missing_facts(false);
        input.set_unattributed(false);
        input.set_input_locked(false);
        input.set_overflow(false);
        // No S3 single-way certificate, run energy, prayer/escape credit, or live threats.
        let admission = Admission::from_decision(decision, WalkAllow::default(), input, 1, false);
        let assessment = admission::assess(route, self.world, &admission);
        let refusal = (!admission::permits(route, self.world, &admission, &assessment))
            .then(|| admission::verdict_refusal(assessment.verdict));
        (assessment, refusal)
    }

    fn check(
        &self,
        query: Query,
        loadout: Loadout,
        state: &WorldState,
        decision: DangerDecision,
    ) -> Observation {
        let route = self.search(query, state, decision)?;
        let (assessment, refusal) = self.rate(query, loadout, state, decision, &route);
        Ok(Rated {
            route,
            assessment,
            refusal,
        })
    }

    fn provision(
        &self,
        query: Query,
        loadout: Loadout,
        state: &mut WorldState,
        base: &Rated,
    ) -> Option<Rated> {
        if base.assessment.verdict != Verdict::Unsurvivable {
            return None;
        }
        let free = base.assessment.input.free_slots;
        let cap = loadout.food + free;
        let decision = Mode::ActiveMiddle.decision();
        let observation = ((loadout.food + 1)..=cap).find_map(|count| {
            // Advice is not a verdict. If present, require a physical match
            // before trying this exact, homogeneous inventory in both search and admission.
            let food_advice = base
                .assessment
                .supplies
                .iter()
                .filter_map(|need| match *need {
                    SupplyNeed::Food {
                        heal_at_least,
                        heal_at_most,
                        count,
                        item,
                    } => Some((heal_at_least, heal_at_most, count, item)),
                    SupplyNeed::Info(_) => None,
                });
            if !food_advice.into_iter().all(|(min, max, need, item)| {
                (i32::from(min)..=i32::from(max)).contains(&self.lobster.heal)
                    && item.is_none_or(|id| id == self.lobster.item_id)
                    && count >= need
            }) {
                return None;
            }
            set_food(state, self.lobster.item_id, count);
            let (assessment, refusal) = self.rate(query, loadout, state, decision, &base.route);
            println!(
                "  provision {count} Lobster: bound={:e} verdict={:?} refusal={refusal:?}",
                assessment.bound, assessment.verdict,
            );
            if refusal.is_some() || assessment.verdict != Verdict::Survivable {
                return None;
            }
            // A survival estimate on the old geometry does not prove that the
            // router can still choose that geometry with this inventory.
            match self.check(query, loadout, state, decision) {
                Ok(rated) if rated.survivable() => Some(rated),
                Err(RouteError::BudgetExhausted) => {
                    println!(
                        "  {}/{} provision({count} Lobster): BudgetExhausted",
                        query.label, loadout.name
                    );
                    None
                }
                _ => None,
            }
        });
        set_food(state, self.lobster.item_id, loadout.food);
        observation
    }
}

fn set_food(state: &mut WorldState, item: i32, count: u8) {
    if count == 0 {
        state.inv.remove(&item);
    } else {
        state.inv.insert(item, i32::from(count));
    }
}

fn transports(route: &Route) -> usize {
    route
        .legs
        .iter()
        .filter(|leg| matches!(leg, Leg::Transport { .. }))
        .count()
}

fn print_rated(label: &str, rated: &Rated) {
    let risk = &rated.assessment;
    let route = &rated.route;
    println!("  {label}: dest={:?} ticks={} transports={} complete={} bound={:e} verdict={:?} refusal={:?} lobster={} free_slots={} supplies={:?}; {}",
        route.dest, route.ticks, transports(route), risk.plan.complete, risk.bound, risk.verdict,
        rated.refusal, risk.input.food_counts[0], risk.input.free_slots, risk.supplies, risk.reason);
}

fn print_crossings(
    rated: &Rated,
    world: &NavWorld,
    combat: &CombatTables,
) -> Result<(), Box<dyn std::error::Error>> {
    let print = producer::zones_view(world)?.ok_or("pack has no zone table")?;
    let table = world.graph.zones.as_ref().ok_or("pack has no zone table")?;
    for (index, crossing) in rated.assessment.plan.crossings.iter().enumerate() {
        let (from, to) = crossing.intervals;
        print!("    crossing {}..={}", crossing.first, crossing.last);
        if let Some(receipt) = rated.assessment.crossings.get(index) {
            print!(" pulse={}", receipt.poison);
        }
        println!();
        for row in &rated.assessment.plan.intervals[usize::from(from)..usize::from(to)] {
            let zone = print.zone(row.zone)?;
            let kind = zone.kind();
            let name = table.name(row.key(print)?);
            if let Some(npc) = kind.npc_id().and_then(|id| combat.npc(id)) {
                println!("      {name} hit={} rate={} style={:?}; 289 npc_names[id={}] config={} strength={:?} tether={} forcemulti={} poison_severity={:?} bespoke={}",
                    row.max_hit, row.rate, row.style, npc.id, npc.config, npc.strength, npc.maxrange,
                    npc.forcemulti, npc.poison_severity, npc.bespoke);
            } else {
                println!(
                    "      {name} hit={} rate={} style={:?}; pack kind={}",
                    row.max_hit,
                    row.rate,
                    row.style,
                    kind.id()
                );
            }
        }
    }
    Ok(())
}

fn same_geometry(a: &Observation, b: &Observation) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => a.route == b.route,
        (Err(a), Err(b)) => a == b,
        _ => false,
    }
}

#[derive(Default)]
struct Classes {
    a: Vec<String>,
    b: Vec<String>,
    c: Vec<String>,
    d: Vec<String>,
    grant_changes: Vec<String>,
}

impl Classes {
    fn record(
        &mut self,
        row: &str,
        matrix: &[Observation; 7],
        provisioned: Option<&Rated>,
        full: bool,
    ) {
        let [held_never, held_middle, _, active_never, active_middle, _, _] = matrix;
        if matches!(held_middle, Err(RouteError::NoPath))
            && (active_middle.as_ref().is_ok_and(Rated::survivable) || provisioned.is_some())
        {
            self.a.push(row.to_string());
        }
        for (before, old, after, new) in [
            (
                Mode::HeldMiddle,
                held_middle,
                Mode::ActiveMiddle,
                active_middle,
            ),
            (Mode::HeldNever, held_never, Mode::ActiveNever, active_never),
        ] {
            if old.as_ref().is_ok_and(|rated| rated.refusal.is_none())
                && !new.as_ref().is_ok_and(|rated| rated.refusal.is_none())
            {
                let label = format!("{row}: {} -> {}", before.name(), after.name());
                self.b.push(label.clone());
                if full {
                    self.c.push(label);
                }
            }
        }
        if let (Ok(strict), Ok(middle)) = (active_never, active_middle) {
            if strict.route != middle.route {
                let shorter_refused = strict.refusal.is_none()
                    && middle.refusal.is_some()
                    && middle.route.ticks < strict.route.ticks;
                let note = if shorter_refused {
                    " (shorter middle route refused; Never completes)"
                } else {
                    ""
                };
                if shorter_refused {
                    println!(
                        "  Class B routes: {row}: Never {} ticks; WhenSurvivable {} ticks refused",
                        strict.route.ticks, middle.route.ticks
                    );
                }
                self.grant_changes.push(format!("{row}{note}"));
                println!(
                    "  geometry {row}{note}:\n    Never: {:?}\n    WhenSurvivable: {:?}",
                    strict.route, middle.route
                );
            }
        }
        for (i, mode) in Mode::ALL.into_iter().enumerate() {
            if let Some(j) = Mode::ALL[..i]
                .iter()
                .position(|before| before.decision().zones() == mode.decision().zones())
            {
                if !same_geometry(&matrix[i], &matrix[j]) {
                    self.d
                        .push(format!("{row}: {} vs {}", Mode::ALL[j].name(), mode.name()));
                }
            }
        }
    }
}

#[derive(Default)]
struct WfComparison {
    class_b: [Vec<String>; 2],
    q1_full_exact_a: [bool; 2],
    q1_replacement_safe: [bool; 2],
}

impl WfComparison {
    const MIDDLE: [Mode; 2] = [Mode::ActiveMiddle, Mode::RequestedMiddle];

    fn record(&mut self, row: &str, mode: Mode, rated: &Rated, candidate: FireCandidate) -> bool {
        let bounds = candidate.bounds;
        let fire = bounds.map(|bound| bound.fire);
        let death = bounds.map(|bound| bound.death_before_fire);
        let sum = bounds.map(|bound| bound.sum);
        let part1_admitted = rated.refusal.is_none();
        let admitted = candidate.verdict == Verdict::Survivable;
        println!(
            "  WF {row} {}: same geometry; part1={:?} bound={:e} admitted={part1_admitted}; fire={fire:?} death_before_fire={death:?} sum={sum:?} verdict={:?} admitted={admitted} visits={}/{} scratch_peak_bytes={}",
            mode.name(),
            rated.assessment.verdict,
            rated.assessment.bound,
            candidate.verdict,
            candidate.visits,
            FIRE_WORK_BUDGET,
            candidate.scratch_peak_bytes,
        );
        if part1_admitted && !admitted {
            let lane = mode
                .wf_lane()
                .expect("only dispatch-eligible modes are compared");
            self.class_b[lane].push(format!("{row}: {} -> {:?}", mode.name(), candidate.verdict));
        }
        admitted
    }

    fn report(&self) {
        for (i, lane) in ["active", "requested"].into_iter().enumerate() {
            let full = self.q1_full_exact_a[i];
            let replacement = self.q1_replacement_safe[i];
            println!(
                "WF candidate Q1 {lane}: full_exact_A={full} replacement_survivable_with_sapphire_and_k<=27={replacement} proceed={}",
                full && replacement,
            );
            println!(
                "WF candidate Class B {lane}: count={}",
                self.class_b[i].len()
            );
            for row in &self.class_b[i] {
                println!("  WF B {lane} {row}");
            }
        }
    }
}

fn print_cell_watches(out: &Rated, back: &Observation) {
    let Ok(back) = back else {
        return;
    };
    let k = u32::from(out.assessment.input.food_counts[0]);
    println!("Q1 replacement fixture: pick={:?} k={k} carried Lobster; out={} return={} route ticks; displayed crossing bites={:?}",
        out.route.dest, out.route.ticks, back.route.ticks,
        out.assessment.crossings.iter().map(|crossing| crossing.bites).collect::<Vec<_>>());
    if transports(&out.route) == 0 && transports(&back.route) == 0 {
        // Walk cost is half a tick per tile (router.rs). The accepted Start
        // and booth budget is 21 ticks. consume.rs2 sets map_clock + 2, so
        // bites can be three ticks apart. Close takes 2; XP allows 38+2+5*4.
        let watch_out = (2.0 * out.route.ticks) as u32 + 21 + 3 * k;
        let watch_back = (2.0 * back.route.ticks) as u32 + 3 * k;
        let deadline = watch_out + 2 + watch_back + 60;
        println!("  watches: out={watch_out} return={watch_back} close=2 xp=60 total={deadline} ticks ({} ms)", deadline * 600);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let path = PathBuf::from(
        std::env::var_os("BOT_NAV_PACK")
            .ok_or("set BOT_NAV_PACK to the revision-289 reference pack")?,
    );
    let world = NavWorld::load_pack(&path)?;
    let combat = shared_tables().map_err(|_| "selected revision-289 combat tables unavailable")?;
    let selected = combat.selected();
    world.bind_named_bank_facts(selected)?;
    let banks = world
        .named_bank_facts()
        .ok_or("missing selected bank facts")?;
    // Q1 always uses the same eligible bank roster from the original account.
    let eligible = banks
        .banks()
        .iter()
        .filter(|bank| {
            bank.routable
                && bank.eligible(
                    |skill| Some(if [0, 2, 3].contains(&skill) { 40 } else { 1 }),
                    |_| false,
                    BankPreferences::default(),
                )
        })
        .collect::<Vec<_>>();
    let bank_targets = eligible.iter().map(|bank| bank.tile).collect::<Vec<_>>();
    if bank_targets.is_empty() {
        return Err("no eligible bank targets".into());
    }
    let lobster = selected
        .item_by_alias("lobster")
        .filter(|item| !item.stackable)
        .ok_or("missing nonstackable Lobster")?;
    let lobster = *combat
        .food(lobster.id)
        .ok_or("selected Lobster is not food")?;
    let probe = Probe {
        world: &world,
        combat: &combat,
        bank_targets: &bank_targets,
        lobster,
    };
    println!("pack={} selected_revision={} NET_AVAILABLE={NET_AVAILABLE}; held part-1 admission and comparison-only WF candidate (no admission change)", path.display(), selected.revision());
    println!(
        "Q1 bank First ({} eligible): {:?}",
        eligible.len(),
        eligible
            .iter()
            .map(|bank| (bank.name, bank.tile))
            .collect::<Vec<_>>()
    );
    let setup = start.elapsed();
    let mut classes = Classes::default();
    let mut wf = WfComparison::default();
    let mut full_q1_a = false;
    let mut replacement_q1_safe = false;
    for loadout in [FULL, REPLACEMENT] {
        let mut state = loadout.state(selected)?;
        set_food(&mut state, lobster.item_id, loadout.food);
        println!(
            "\n{}: combat=36 HP={} Prayer={} poison=Clear inv={:?} worn={:?}",
            loadout.name, loadout.hp, loadout.prayer, state.inv, state.worn
        );
        for query in QUERIES {
            let start = Instant::now();
            let row = format!("{}/{}", query.label, loadout.name);
            println!("{row} {:?} -> {:?}", query.from, query.to);
            let mut wf_admitted = [false; Mode::ALL.len()];
            let matrix = Mode::ALL.map(|mode| {
                let decision = mode.decision();
                let start = Instant::now();
                let observation = probe.check(query, loadout, &state, decision);
                let elapsed = start.elapsed();
                let label = format!("{} {decision:?} {} us", mode.name(), elapsed.as_micros());
                match &observation {
                    Ok(rated) => print_rated(&label, rated),
                    Err(error) => println!("  {label}: {error:?}"),
                }
                if mode.wf_lane().is_some() {
                    match &observation {
                        Ok(rated) => {
                            let candidate =
                                admission::fire_candidate(&rated.route, &world, &rated.assessment);
                            wf_admitted[mode as usize] = wf.record(&row, mode, rated, candidate);
                        }
                        Err(error) => println!(
                            "  WF {row} {}: no same-route comparison ({error:?})",
                            mode.name()
                        ),
                    }
                }
                observation
            });
            let held = &matrix[Mode::HeldMiddle as usize];
            let middle = matrix[Mode::ActiveMiddle as usize].as_ref().ok();
            let provisioned = middle
                .filter(|_| {
                    matches!(held, Err(RouteError::NoPath))
                        || (query.to.is_none() && loadout.replacement)
                })
                .and_then(|rated| probe.provision(query, loadout, &mut state, rated));
            if let Some(rated) = middle {
                print_crossings(rated, &world, &combat)?;
            }
            if let (Ok(strict), Some(middle)) = (&matrix[Mode::ActiveNever as usize], middle) {
                if strict.route != middle.route {
                    println!("  strict route crossings:");
                    print_crossings(strict, &world, &combat)?;
                }
            }
            if let Some(rated) = &provisioned {
                print_rated("active WhenSurvivable after concrete provisioning", rated);
                let candidate = admission::fire_candidate(&rated.route, &world, &rated.assessment);
                let label = format!(
                    "{row} provisioned k={}",
                    rated.assessment.input.food_counts[0]
                );
                // Active and requested WhenSurvivable have the same grant and
                // part-1 enforcement. Price the concretely re-assessed route once.
                for mode in WfComparison::MIDDLE {
                    wf.record(&label, mode, rated, candidate);
                }
                if middle.is_some_and(|base| base.route != rated.route) {
                    println!("    provisioned route: {:?}", rated.route);
                    print_crossings(rated, &world, &combat)?;
                }
            }
            classes.record(&row, &matrix, provisioned.as_ref(), !loadout.replacement);
            if query.to.is_none() {
                let actual_safe = middle.filter(|rated| rated.survivable());
                if loadout.replacement {
                    let safe = actual_safe.or(provisioned.as_ref());
                    let reverse = Query::od("Q2 reverse", SEERS, RESET);
                    let decision = Mode::ActiveMiddle.decision();
                    match probe.check(reverse, loadout, &state, decision) {
                        Ok(back) => print_rated("Q2 reverse (reference return geometry)", &back),
                        Err(error) => {
                            println!("  Q2 reverse (reference return geometry): {error:?}")
                        }
                    }
                    if let Some(safe) = safe {
                        let minimum = safe.assessment.input.food_counts[0];
                        let seed = if minimum == 0 {
                            // The replacement cell carries at least one Lobster,
                            // even when the no-food estimate passes.
                            set_food(&mut state, lobster.item_id, 1);
                            let seeded = probe.check(query, loadout, &state, decision);
                            if let Ok(rated) = &seeded {
                                print_rated("Q1 replacement with one seed Lobster", rated);
                            }
                            Some(seeded)
                        } else {
                            None
                        };
                        let seeded = seed
                            .as_ref()
                            .map_or(Some(safe), |result| result.as_ref().ok());
                        if let Some(seeded) = seeded.filter(|rated| rated.survivable()) {
                            let k = seeded.assessment.input.food_counts[0];
                            replacement_q1_safe = k <= CELL_FOOD_CAP;
                            set_food(&mut state, lobster.item_id, k);
                            let candidate = admission::fire_candidate(
                                &seeded.route,
                                &world,
                                &seeded.assessment,
                            );
                            let label = format!("{row} replacement k={k} with sapphire");
                            for (lane, mode) in WfComparison::MIDDLE.into_iter().enumerate() {
                                let admitted = wf.record(&label, mode, seeded, candidate);
                                wf.q1_replacement_safe[lane] = k <= CELL_FOOD_CAP && admitted;
                            }
                            let actual_return =
                                Query::od("return from winning bank", seeded.route.dest, RESET);
                            let back = probe.check(actual_return, loadout, &state, decision);
                            match &back {
                                Ok(back) => print_rated(
                                    "Return from winning bank (seed inventory; geometry only)",
                                    back,
                                ),
                                Err(error) => println!("  Return from winning bank: {error:?}"),
                            }
                            print_cell_watches(seeded, &back);
                        }
                        set_food(&mut state, lobster.item_id, loadout.food);
                    }
                } else {
                    full_q1_a = matches!(held, Err(RouteError::NoPath)) && actual_safe.is_some();
                    for (lane, mode) in WfComparison::MIDDLE.into_iter().enumerate() {
                        wf.q1_full_exact_a[lane] =
                            matches!(held, Err(RouteError::NoPath)) && wf_admitted[mode as usize];
                    }
                }
            }
            println!("  {row} elapsed_us={}", start.elapsed().as_micros());
        }
    }
    println!("\nClass A: {:?}", classes.a);
    println!("Class B: {:?}", classes.b);
    println!("Class C (full/Clear): {:?}", classes.c);
    println!("Class D (identical router inputs): {:?}", classes.d);
    println!(
        "Route changes (different grant): {:?}",
        classes.grant_changes
    );
    println!(
        "Q1 full_exact_A={full_q1_a} replacement_survivable_with_sapphire={replacement_q1_safe}"
    );
    wf.report();
    let elapsed = start.elapsed();
    println!(
        "Timing: setup_ms={:.3} matrix_ms={:.3} elapsed_ms={:.3}",
        setup.as_secs_f64() * 1e3,
        elapsed.saturating_sub(setup).as_secs_f64() * 1e3,
        elapsed.as_secs_f64() * 1e3
    );
    println!(
        "{}",
        if full_q1_a && replacement_q1_safe {
            "proceed"
        } else {
            "hold"
        }
    );
    if !classes.d.is_empty() {
        return Err("identical router inputs produced different geometry".into());
    }
    Ok(())
}
