use super::super::{
    run_with_template, step_nav_bot, step_walk_arm_follow, tele_args, NavBot, PendingBankFetch,
    SharedClientTemplate, WalkArm,
};
use super::leg_types::{
    holding, install_throwaway_home, is_loc_op, is_npc_op, legs, live, live_profile, near,
    on_packed_stand, open_send_after_pump, post_relog_login, rows, wearing, Access, LegRun,
    LegSpec, Live, OpenSend, Owner, Phase, BANKS, BONES, DAGGER, LEG_TIMEOUT, SEED,
};
use api::interact;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;
use nav_planner::bank_fetch::{plan_bank_fetch, BankStep};
use nav_planner::pack::BankAccess;
use nav_planner::router::{FindOptions, Leg, MissingReq, Route};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vault::{Profile, ProfileSettings};

fn drive(client: &mut Client, live: &Mutex<Live>) {
    let mut g = live.lock();
    g.snap.rebuild(client);
    let now = Instant::now();
    let here = g.snap.tile();
    let legs = legs();
    match g.phase.clone() {
        Phase::WaitReady | Phase::TutSkip | Phase::Relog | Phase::WaitRelog => {
            drive_login(client, &mut g, now)
        }
        Phase::TutorialReseed | Phase::WaitTutorialReseed => drive_reseed(client, &mut g, now),
        Phase::Tele { .. }
        | Phase::WaitStreet { .. }
        | Phase::Seed { .. }
        | Phase::WaitSeeded { .. } => drive_leg(client, &mut g, here, &legs, now),
        Phase::Run { leg } => run_leg(client, &mut g, leg, legs[leg], now),
        Phase::Pass | Phase::Fail(_) => {}
    }
}

/// The login phases: the ready frame, the tutorial skip, and the relog that
/// binds the side tabs.
fn drive_login(client: &mut Client, g: &mut Live, now: Instant) {
    match g.phase.clone() {
        Phase::WaitReady => {
            if client.ingame && client.scene_state == 2 && g.snap.local_player().is_some() {
                println!(
                    "live_bank_fetch: ready tile={:?} scene={}",
                    g.snap.tile(),
                    g.snap.scene_state()
                );
                g.phase = Phase::TutSkip;
            }
        }
        Phase::TutSkip if now.duration_since(g.last_cheat) > Duration::from_millis(400) => {
            let _ = interact::cheat(client, scenario::tutorial::TUTORIAL_SETVAR);
            g.last_cheat = now;
            g.phase = Phase::Relog;
        }
        // A tutorial-skipped account binds its side tabs (the inv tab
        // among them) only at the next login.
        Phase::Relog if now.duration_since(g.last_cheat) > Duration::from_secs(2) => {
            let ifaces = Arc::clone(&client.ifaces);
            if !interact::logout(client, &ifaces) {
                g.phase = Phase::Fail("logout iface missing".into());
                return;
            }
            g.last_cheat = now;
            g.snap = GameSnapshot::new();
            g.phase = Phase::WaitRelog;
        }
        Phase::WaitRelog => {
            if client.ingame
                && client.scene_state == 2
                && g.snap.local_player().is_some()
                && g.snap.inventory_size() > 0
            {
                println!(
                    "live_bank_fetch: relogged tile={:?} side_icon[3]={} inventory_size={}",
                    g.snap.tile(),
                    client.side_icon[3],
                    g.snap.inventory_size()
                );
                g.phase = Phase::TutorialReseed;
            } else if now.duration_since(g.last_cheat) > Duration::from_secs(60) {
                g.phase = Phase::Fail("no inv tab 60s after the relog".into());
            }
        }
        _ => {}
    }
}

/// The post-relog tutorial reseed: send it, then wait for its confirmation.
fn drive_reseed(client: &mut Client, g: &mut Live, now: Instant) {
    match g.phase.clone() {
        Phase::TutorialReseed => {
            // Fresh-account post-relog reseed: the kit-close queue has
            // already run in the new session, so this `setvar` sticks. The
            // dagger wear below needs `tutorial > 400` for the combat tab.
            let baseline = scenario::tutorial::chat_baseline(&g.snap);
            let reseed = scenario::tutorial::PostRelogTutorial::new(baseline);
            reseed.send_reseed(client);
            g.tutorial_reseed = Some(reseed);
            g.last_cheat = now;
            g.phase = Phase::WaitTutorialReseed;
        }
        Phase::WaitTutorialReseed => {
            let reseed = g
                .tutorial_reseed
                .as_ref()
                .expect("tutorial reseed armed before waiting");
            match reseed.check(&g.snap) {
                Ok(true) => {
                    println!("{}", scenario::tutorial::confirmation_log());
                    g.phase = Phase::Tele { leg: 0 };
                    g.last_cheat = now;
                }
                Ok(false) => {}
                Err(error) => {
                    g.phase = Phase::Fail(error);
                }
            }
        }
        _ => {}
    }
}

/// The leg phases: teleport to the street, wait for it to settle, seed the
/// leg's items, then plan and start the leg's session.
fn drive_leg(
    client: &mut Client,
    g: &mut Live,
    here: Option<(i32, i32, i32)>,
    legs: &[LegSpec],
    now: Instant,
) {
    match g.phase.clone() {
        Phase::Tele { leg } if now.duration_since(g.last_cheat) > Duration::from_millis(400) => {
            let street = BANKS[legs[leg].bank].1;
            let _ = interact::cheat(client, &tele_args(street));
            g.last_cheat = now;
            g.run = LegRun {
                started: Some(now),
                ..LegRun::default()
            };
            g.phase = Phase::WaitStreet { leg };
        }
        Phase::WaitStreet { leg } => drive_wait_street(client, g, leg, here, legs, now),
        Phase::Seed { leg, next }
            if now.duration_since(g.last_cheat) > Duration::from_millis(600) =>
        {
            let _ = interact::cheat(client, SEED[next]);
            g.last_cheat = now;
            g.phase = if next + 1 < SEED.len() {
                Phase::Seed {
                    leg,
                    next: next + 1,
                }
            } else {
                Phase::WaitSeeded { leg }
            };
        }
        Phase::WaitSeeded { leg } => {
            if check_seeded(g, leg, now) {
                plan_seeded_leg(g, leg, legs[leg], here, now);
            }
        }
        _ => {}
    }
}

/// The street wait of a leg: fail after 60 seconds off the street, and re-close
/// or re-teleport while the player is still off it.
fn drive_wait_street(
    client: &mut Client,
    g: &mut Live,
    leg: usize,
    here: Option<(i32, i32, i32)>,
    legs: &[LegSpec],
    now: Instant,
) {
    if g.run
        .started
        .is_some_and(|t| now.duration_since(t) > Duration::from_secs(60))
    {
        g.phase = Phase::Fail(format!(
            "leg {leg}: never settled on the street at {here:?}"
        ));
        return;
    }
    let spec = legs[leg];
    let street = BANKS[spec.bank].1;
    let off_street = on_packed_stand(&g.full, here) || !near(here, street, 4);
    if off_street || g.snap.bank_component_id() >= 0 {
        if now.duration_since(g.last_cheat) > Duration::from_secs(2) {
            if g.snap.bank_component_id() >= 0 {
                let mut ix = interact::Interactions::new(&g.snap, client);
                let _ = ix.close_modal();
            } else {
                let _ = interact::cheat(client, &tele_args(street));
            }
            g.last_cheat = now;
        }
        return;
    }
    g.phase = Phase::Seed { leg, next: 0 };
}

/// Whether the leg's seeding shows: the bones are carried and the dagger is
/// neither worn nor held. Fails the leg after 10 seconds without it.
fn check_seeded(g: &mut Live, leg: usize, now: Instant) -> bool {
    let seeded = g
        .snap
        .inventory()
        .iter()
        .filter(|it| it.def.id == BONES)
        .map(|it| it.count)
        .sum::<i32>()
        >= 3
        && !wearing(&g.snap, DAGGER)
        && !holding(&g.snap, DAGGER);
    if !seeded && now.duration_since(g.last_cheat) > Duration::from_secs(10) {
        g.phase = Phase::Fail(format!(
            "leg {leg}: seeding never showed: inventory={:?} equipment={:?} inv()={:?}",
            rows(g.snap.inventory()),
            rows(g.snap.equipment()),
            g.snap.inv()
        ));
    }
    seeded
}

/// Plan a seeded leg's session from the player's tile, validate the plan's
/// order and stands, and arm it on the leg's owner.
fn plan_seeded_leg(
    g: &mut Live,
    leg: usize,
    spec: LegSpec,
    here: Option<(i32, i32, i32)>,
    now: Instant,
) {
    let world = g.world(spec);
    let (x, z, level) = here.expect("seeded player tile");
    let from = WorldTile { x, z, level };
    let state = WorldState::from_snapshot(&g.snap).with_map_members(true);
    let Ok(fetch) = plan_bank_fetch(
        &[MissingReq::WearAny { ids: vec![DAGGER] }],
        &state,
        &[(DAGGER, 1)],
        world.banks(),
        from,
        &world.collision,
        &world.graph,
        FindOptions::default(),
        &[],
    ) else {
        g.phase = Phase::Fail(format!("leg {leg} {spec:?}: no plan from {from:?}"));
        return;
    };
    let BankStep::Walk {
        x: wx,
        z: wz,
        level: wl,
    } = fetch.steps[0]
    else {
        g.phase = Phase::Fail(format!("leg {leg}: plan starts {:?}", fetch.steps));
        return;
    };
    let expected = [
        BankStep::Open,
        BankStep::Withdraw {
            id: DAGGER,
            count: 1,
        },
        BankStep::Wear { id: DAGGER },
    ];
    if fetch.steps[1..] != expected {
        g.phase = Phase::Fail(format!("leg {leg}: plan order {:?}", fetch.steps));
        return;
    }
    // Judged against the leg's own table: a booth-only leg may plan
    // the booth's aisle-side tile, which is a banker's spawn in the
    // full table but no stand of this one (the Walk then falls back
    // to a routable access tile).
    if on_packed_stand(&world, Some((wx, wz, wl))) {
        g.phase = Phase::Fail(format!("leg {leg}: Walk planned onto a stand"));
        return;
    }
    let pending = PendingBankFetch {
        steps: fetch.steps.clone().into(),
        dest: from,
        opts: FindOptions::default(),
        final_route: crate::walk_plan::RoutePath::legacy(Arc::new(Route {
            legs: vec![Leg::Walk { tiles: vec![from] }],
            dest: from,
            ticks: 1.0,
        })),
        avoid: Vec::new(),
        progress: Default::default(),
    };
    println!(
        "live_bank_fetch: leg {leg} {} {:?} {:?} from={from:?} plan={:?}",
        BANKS[spec.bank].0, spec.access, spec.owner, fetch.steps
    );
    match spec.owner {
        Owner::Script => {
            let name = g.name.clone();
            g.navs.lock().expect("navs mutex poisoned").insert(
                name,
                NavBot {
                    bank_fetch: Some(pending),
                    ..Default::default()
                },
            );
        }
        Owner::Panel => {
            g.arm = WalkArm {
                bank_fetch: Some(pending),
                ..Default::default()
            };
        }
    }
    g.run = LegRun {
        started: Some(now),
        front: fetch.steps.first().cloned(),
        ..LegRun::default()
    };
    g.phase = Phase::Run { leg };
}

fn run_leg(client: &mut Client, g: &mut Live, leg: usize, spec: LegSpec, now: Instant) {
    let label = format!(
        "leg {leg} {} {:?} {:?}",
        BANKS[spec.bank].0, spec.access, spec.owner
    );
    if g.run
        .started
        .is_some_and(|t| now.duration_since(t) > LEG_TIMEOUT)
    {
        g.phase = Phase::Fail(format!(
            "{label}: no finish in {LEG_TIMEOUT:?}, front={:?}",
            g.run.front
        ));
        return;
    }
    let Some(here) = g.snap.tile() else {
        return;
    };
    // Production pumps once per player tick: (gens.player, here) moved.
    if g.run.latch != Some((client.gens.player, here))
        && !pump_leg_once(client, g, spec, here, &label)
    {
        return;
    }
    if g.snap.bank_loaded() && !g.run.bank_facts_logged {
        g.run.bank_facts_logged = true;
        println!(
            "live_bank_fetch: {label}: bank open: side_icon[3]={} inventory={:?} inv()={:?} bank_side={:?}",
            client.side_icon[3],
            rows(g.snap.inventory()),
            g.snap.inv(),
            rows(g.snap.bank_side()),
        );
    }
    if g.session_front(spec.owner).is_some() {
        return;
    }
    finish_leg(client, g, leg, spec, &label, now);
}

/// One pump of a leg's session on this player tick: the owner's pump, the Open
/// witness it may emit, and the front step it moved to. Returns `false` when the
/// leg fails on this pump.
fn pump_leg_once(
    client: &mut Client,
    g: &mut Live,
    spec: LegSpec,
    here: (i32, i32, i32),
    label: &str,
) -> bool {
    let world = g.world(spec);
    let key = (client.gens.player, here);
    g.run.latch = Some(key);
    let front_before = g.session_front(spec.owner).flatten();
    // Menu actions persist across client ticks. Clear the action slot so
    // the witness below can only use an interaction emitted by this pump.
    client.menu_action[0] = -1;
    match spec.owner {
        Owner::Script => {
            let name = g.name.clone();
            step_nav_bot(
                client,
                crate::script_runtime::NavStepContext {
                    name: &name,
                    here: Some(here),
                    snapshot: &g.snap,
                    navs: &g.navs,
                    statuses: &g.statuses,
                    world: Some(&world),
                    hold: false,
                    map_members: true,
                },
                None,
                || unreachable!("the harness never arms a radius walk"),
            );
        }
        Owner::Panel => {
            step_walk_arm_follow(
                client,
                &g.snap,
                &mut g.arm,
                Some(&world),
                here,
                true,
                Some(&g.name),
            );
        }
    }
    g.run.pumps += 1;
    let front_after = g.session_front(spec.owner).flatten();
    let action = (
        client.menu_action[0],
        client.menu_param_a[0],
        client.menu_param_b[0],
        client.menu_param_c[0],
    );
    if let Some(open) = open_send_after_pump(
        front_before == Some(BankStep::Open) || front_after == Some(BankStep::Open),
        spec.access,
        action,
        here,
        key.0,
    ) {
        println!(
            "live_bank_fetch: {label}: Open send witness player_tick={} action={} args=({},{},{}) from={:?}",
            open.tick,
            open.action.0,
            open.action.1,
            open.action.2,
            open.action.3,
            open.from,
        );
        g.run.open = Some(open);
    } else if front_before == Some(BankStep::Open) && action.0 != -1 {
        println!(
            "live_bank_fetch: {label}: ignored non-Open witness player_tick={} action={}",
            key.0, action.0
        );
    } else if front_after == Some(BankStep::Open) {
        println!(
            "live_bank_fetch: {label}: no expected Open action player_tick={} action={}",
            key.0, action.0
        );
    }
    if front_after != g.run.front {
        println!(
            "live_bank_fetch: {label}: {:?} -> {front_after:?} here={here:?} pumps={} player_tick={} bank_com={} inventory={:?} bank_side={:?} worn={:?}",
            g.run.front,
            g.run.pumps,
            key.0,
            g.snap.bank_component_id(),
            rows(g.snap.inventory()),
            rows(g.snap.bank_side()),
            rows(g.snap.equipment()),
        );
        if matches!(g.run.front, Some(BankStep::Walk { .. }))
            && on_packed_stand(&g.full, Some(here))
        {
            g.phase = Phase::Fail(format!("{label}: Walk arrived on a stand {here:?}"));
            return false;
        }
        g.run.front = front_after;
    }
    true
}

/// The end of a leg whose session has ended: it must have worn the dagger with the
/// bones intact, and its Open must have used the leg's own access. Then it passes
/// and the next leg starts.
fn finish_leg(
    client: &mut Client,
    g: &mut Live,
    leg: usize,
    spec: LegSpec,
    label: &str,
    now: Instant,
) {
    // The session ended: it must have fetched and worn the dagger.
    if !wearing(&g.snap, DAGGER) {
        g.phase = Phase::Fail(format!(
            "{label}: session ended at {:?} without the dagger worn; equipment={:?} inventory={:?}",
            g.run.front,
            rows(g.snap.equipment()),
            rows(g.snap.inventory())
        ));
        return;
    }
    if g.snap
        .inv()
        .iter()
        .filter(|&&(id, _)| id == BONES)
        .map(|&(_, count)| count)
        .sum::<i32>()
        != 3
    {
        g.phase = Phase::Fail(format!("{label}: the fetch changed the carried bones"));
        return;
    }
    // The equipment observation can precede the bank-close observation by a
    // player tick. Keep the close gate active until it lands or LEG_TIMEOUT.
    if g.snap.bank_component_id() >= 0 {
        println!(
            "live_bank_fetch: {label}: waiting for bank-close observation player_tick={}",
            client.gens.player
        );
        return;
    }
    let Some(open) = g.run.open else {
        g.phase = Phase::Fail(format!("{label}: no Open send observed"));
        return;
    };
    let Some(used) = open_used(client, g, spec, open, label) else {
        return;
    };
    let line = format!(
        "{label}: worn dagger, bones retained, bank closed; Open tick={} used {used}; {} pumps, {:.1}s",
        open.tick,
        g.run.pumps,
        g.run
            .started
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(0.0)
    );
    println!("live_bank_fetch: PASS {line}");
    g.passed.push(line);
    g.arm = WalkArm::default();
    g.navs.lock().expect("navs mutex poisoned").clear();
    g.phase = if leg + 1 < legs().len() {
        Phase::Tele { leg: leg + 1 }
    } else {
        Phase::Pass
    };
}

/// Describe the Open that used the leg's access: the player's own booth for a
/// booth leg, or a banker for a banker leg. `None` (with the leg failed) otherwise.
fn open_used(
    client: &Client,
    g: &mut Live,
    spec: LegSpec,
    open: OpenSend,
    label: &str,
) -> Option<String> {
    let (action, a, b, c) = open.action;
    let from = open.from;
    match spec.access {
        Access::Booth => {
            let (bx, bz) = client_scene_to_world(client, b, c);
            let own = (bx - from.0).abs().max((bz - from.1).abs()) == 1;
            let booth = g.world(spec).banks().iter().any(|s| {
                s.tile.x == bx && s.tile.z == bz && matches!(s.access, BankAccess::Booth { .. })
            });
            if !is_loc_op(action) || !own || !booth {
                g.phase = Phase::Fail(format!(
                    "{label}: Open was not the player's own booth: action={action} loc=({bx},{bz}) from={from:?}"
                ));
                return None;
            }
            Some(format!("booth ({bx},{bz}) from {from:?}"))
        }
        Access::Banker => {
            let npc = g.snap.npcs().iter().find(|n| n.index == a as usize);
            if !is_npc_op(action) {
                g.phase = Phase::Fail(format!(
                    "{label}: Open did not use a banker: action={action}"
                ));
                return None;
            }
            Some(format!(
                "banker {:?} at {:?} from {from:?}",
                npc.and_then(|n| n.name.clone()),
                npc.map(|n| n.tile)
            ))
        }
    }
}

fn client_scene_to_world(client: &Client, sx: i32, sz: i32) -> (i32, i32) {
    (client.map_build_base_x + sx, client.map_build_base_z + sz)
}

#[cfg_attr(test, test)]
#[cfg_attr(test, ignore = "requires LIVE=1 and the tunnelled local 289 engine")]
pub fn live_bankbudget_fetch_from_the_street() {
    assert!(
        live(),
        "live_bankbudget_fetch_from_the_street requires LIVE=1"
    );
    let scratch = install_throwaway_home();
    let options = live_profile(&scratch.path);
    let pack = options
        .nav_pack
        .clone()
        .expect("baked 289 navpack for live BankBudget");
    let bytes = std::fs::read(&pack).expect("read baked pack");
    let full = Arc::new(NavWorld::from_bytes(&bytes).expect("load baked pack"));
    let (collision, graph, stands) = nav_planner::pack::decode(&bytes).expect("decode baked pack");
    drop(bytes);
    let booths = Arc::new(NavWorld::from_parts(
        collision,
        graph,
        stands
            .into_iter()
            .filter(|stand| matches!(stand.access, BankAccess::Booth { .. }))
            .collect(),
    ));
    assert!(
        full.banks().len() >= 64 && booths.banks().len() < full.banks().len(),
        "live proof needs the real packed stand table, got {} ({} booths)",
        full.banks().len(),
        booths.banks().len()
    );
    println!(
        "live_bank_fetch: port={:?} http={:?} cache={:?} stands={} booths={}",
        options.port,
        options.http_port,
        options.cache_dir,
        full.banks().len(),
        booths.banks().len()
    );
    let profile = options
        .resolve_preset(None)
        .expect("live profile resolve")
        .bind()
        .expect("live profile bind");
    let template =
        SharedClientTemplate::load(Arc::clone(&profile)).expect("live template/world load");
    let name = format!(
        "f{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            % 1_000_000_000
    );
    let profiles = vec![Profile {
        username: name.clone(),
        password: name.clone().into(),
        uid: 274_279_003,
        settings: ProfileSettings::default(),
    }];
    let account_name = name.clone();
    let live_state = Arc::new(Mutex::new(Live {
        phase: Phase::WaitReady,
        last_cheat: Instant::now()
            .checked_sub(Duration::from_secs(1))
            .expect("instant arithmetic stays in the clock range"),
        full,
        booths,
        snap: GameSnapshot::new(),
        navs: Arc::default(),
        statuses: Arc::default(),
        arm: WalkArm::default(),
        run: LegRun::default(),
        name,
        passed: Vec::new(),
        tutorial_reseed: None,
    }));
    let hook_state = Arc::clone(&live_state);
    let play = run_with_template(
        template,
        true,
        profiles,
        |_| (None, None),
        move |c, _, _| drive(c, &hook_state),
    )
    .expect("live play starts");
    let deadline = Instant::now() + LEG_TIMEOUT * legs().len() as u32 + Duration::from_secs(120);
    let mut relog_posted = false;
    loop {
        let phase = live_state.lock().phase.clone();
        if matches!(phase, Phase::WaitRelog) && !relog_posted {
            relog_posted = true;
            post_relog_login(&play, &account_name);
        }
        match phase {
            Phase::Pass => {
                let s = play.statuses();
                assert!(
                    s.iter().any(|row| row.ingame && row.scene_state == 2),
                    "live bank fetch without ingame scene 2"
                );
                for line in &live_state.lock().passed {
                    println!("live_bank_fetch: {line}");
                }
                println!("PASS: live_bankbudget_fetch_from_the_street");
                return;
            }
            Phase::Fail(msg) => panic!("FAIL: live_bankbudget_fetch_from_the_street: {msg}"),
            _ => {
                if Instant::now() >= deadline {
                    panic!(
                        "FAIL: live_bankbudget_fetch_from_the_street timeout in {:?}; statuses={:?}",
                        phase,
                        play.statuses()
                    );
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}
