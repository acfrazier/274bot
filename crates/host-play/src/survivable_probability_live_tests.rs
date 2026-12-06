//! Real Engine-L probability admission cells. Only account state is seeded.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use api::interact::{self, Interactions};
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::client::SessionExitReason;
use client::client::Client;
use nav_planner::router::{FindOptions, Route};
use nav_planner::world::NavWorld;
use nav_planner::zones::ZoneExempt;
use nav_planner::WorldState;
use script::combat::risk::Verdict;
use script::native::RiskPolicy;
use serde_json::{json, Value};

use super::{assess, capture, condition_tables, permits, Admission};
use crate::script_runtime::NavBot;
use crate::{ProfileOptions, SharedClientTemplate, SlotStatus};

#[derive(Default)]
struct Logs(Mutex<Vec<Value>>);
static LOGS: Logs = Logs(Mutex::new(Vec::new()));
static INSTALL: std::sync::Once = std::sync::Once::new();
impl api::hostlog::Sink for Logs {
    fn record(&self, record: &api::hostlog::Record<'_>) {
        if matches!(record.source, api::hostlog::Source::Nav) {
            self.0.lock().unwrap().push(json!({
                "slot": record.slot, "tick": record.tick, "message": record.message,
            }));
        }
    }
}

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

struct Rig {
    client: Client,
    snapshot: GameSnapshot,
    pump: host::Pump,
    world: Arc<NavWorld>,
    navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    statuses: Arc<Mutex<Vec<SlotStatus>>>,
    name: String,
    members: bool,
    was_ingame: bool,
    frames: Vec<Value>,
    last_recorded: u32,
    setup_path: PathBuf,
    setup_events: Vec<Value>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.client.logout();
    }
}
impl Rig {
    fn frame(&mut self, follow: bool) {
        self.client.mainloop();
        let drain = self.pump.drain_client(&self.client);
        host::publish_snapshot(&mut self.snapshot, &self.client, drain);
        let ingame = self.snapshot.ingame();
        {
            let mut navs = self.navs.lock().unwrap();
            let bot = navs.get_mut(&self.name).unwrap();
            if ingame && !self.was_ingame {
                bot.condition.session_started(
                    self.snapshot.tick(),
                    self.client.chat_seq as i32,
                    condition_tables(&self.world),
                );
            }
            bot.condition.observe_frame(&self.snapshot, &drain);
        }
        self.was_ingame = ingame;
        api::hostlog::set_tick(self.snapshot.tick());
        if follow && drain.packet_delta != 0 {
            crate::script_runtime::step_nav_bot(
                &mut self.client,
                crate::script_runtime::NavStepContext {
                    name: &self.name,
                    here: self.snapshot.tile(),
                    snapshot: &self.snapshot,
                    navs: &self.navs,
                    statuses: &self.statuses,
                    world: Some(&self.world),
                    hold: false,
                    map_members: self.members,
                },
                None,
                || Arc::new(api::query::ReachQueryView::unavailable()),
            );
        }
        if self.snapshot.tick() != self.last_recorded {
            self.last_recorded = self.snapshot.tick();
            let navs = self.navs.lock().unwrap();
            let bot = &navs[&self.name];
            let fact = bot.condition.published();
            let hits = self.client.local_player.as_ref().map(|player| {
                json!({
                    "values": player.entity.damage_values,
                    "types": player.entity.damage_types,
                    "expires_client_cycle": player.entity.damage_cycles,
                })
            });
            let frame = json!({
                "tick": self.snapshot.tick(), "tile": self.snapshot.tile(),
                "hp": fact.hp, "poison": format!("{:?}", fact.poison),
                "hitmarks": hits,
                "route_armed": bot.route.is_some(),
                "refusal": format!("{:?}", bot.risk_refusal),
            });
            self.frames.push(frame);
            if ingame && fact.hp_max != 0 {
                assert_ne!(fact.hp, 0, "death at {:?}", self.snapshot.tile());
            }
        }
    }

    fn until(&mut self, budget: u32, follow: bool, ready: impl Fn(&Self) -> bool) {
        let start = self.snapshot.tick();
        let watchdog = Instant::now() + Duration::from_secs(90 + u64::from(budget));
        loop {
            self.frame(follow);
            if ready(self) {
                return;
            }
            assert!(
                self.snapshot.tick().saturating_sub(start) <= budget,
                "observed-tick budget {budget} at {:?}",
                self.snapshot.tile()
            );
            assert!(
                Instant::now() < watchdog,
                "no game progress at {:?}",
                self.snapshot.tile()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn send(&mut self, action: impl FnOnce(&GameSnapshot, &mut Client)) {
        action(&self.snapshot, &mut self.client);
    }

    fn cheat(&mut self, command: &str) {
        self.send(|_, client| assert!(interact::cheat(client, command).is_sent(), "{command}"));
    }

    fn logout_clean(&mut self) {
        self.send(|_, client| {
            let ifaces = Arc::clone(&client.ifaces);
            assert!(
                interact::logout(client, &ifaces),
                "logout button unavailable"
            );
        });
        self.until(150, false, |rig| !rig.snapshot.ingame());
    }

    fn record_setup(&mut self, event: Value) {
        eprintln!("P1C_SETUP {event}");
        self.setup_events.push(event);
        let setup = json!({"account": self.name, "events": self.setup_events});
        std::fs::write(&self.setup_path, serde_json::to_vec_pretty(&setup).unwrap()).unwrap();
    }

    fn relog(&mut self) {
        let request_tick = self.snapshot.tick();
        self.logout_clean();
        let logout_tick = self.snapshot.tick();
        let exit = self.client.take_session_exit_reason();
        self.record_setup(json!({
            "phase": "logout_observed", "request_tick": request_tick,
            "tick": logout_tick, "exit": format!("{exit:?}"),
        }));
        assert!(
            matches!(exit, Some(SessionExitReason::ServerLogout { .. })),
            "relog requires a server logout acknowledgement, not a local disconnect"
        );
        // World.ts sends Logout before its asynchronous save completes. Reuse
        // nav_gated_entrances_live's fixture-only code-5 release policy.
        let started = Instant::now();
        let budget = Duration::from_secs(30);
        let cadence = Duration::from_secs(5);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = self.client.login(&self.name, &self.name, false);
            self.record_setup(json!({
                "phase": "login_after_logout", "logout_tick": logout_tick,
                "attempt": attempt, "elapsed_ms": started.elapsed().as_millis(),
                "accepted": result.is_ok(),
                "response_code": result.as_ref().err().map(|error| error.code),
            }));
            match result {
                Ok(()) => break,
                Err(error) => {
                    assert_eq!(error.code, 5, "relog refused: {error:?}");
                    assert!(
                        started.elapsed() + cadence < budget,
                        "account ownership was not released within {budget:?}"
                    );
                    let retry_at = Instant::now() + cadence;
                    self.until(150, false, |_| Instant::now() >= retry_at);
                }
            }
        }
        self.until(150, false, |rig| {
            rig.snapshot.ingame()
                && rig.snapshot.attached()
                && rig.snapshot.scene_state() == 2
                && rig
                    .snapshot
                    .side_tabs()
                    .iter()
                    .any(|tab| tab.index == 3 && tab.available)
                && rig.navs.lock().unwrap()[&rig.name]
                    .condition
                    .current()
                    .is_some()
        });
    }

    fn tele(&mut self, origin: WorldTile) {
        self.cheat(&interact::tele_args(origin.level, origin.x, origin.z));
        self.until(100, false, |rig| {
            rig.snapshot.scene_state() == 2
                && rig.snapshot.tile() == Some((origin.x, origin.z, origin.level))
        });
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Arrive,
    Refuse,
}
#[derive(Clone, Copy)]
struct Cell {
    name: &'static str,
    origin: WorldTile,
    destination: WorldTile,
    hp: u8,
    mode: Mode,
}

fn template() -> (Arc<crate::ServerProfile>, Arc<SharedClientTemplate>) {
    let required = |name| PathBuf::from(std::env::var_os(name).expect(name));
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(47594),
        http_port: Some(3080),
        engine_dir: Some(required("WORLD_ENGINE_DIR")),
        cache_dir: Some(required("BOT_CACHE_DIR")),
        unpack_dir: Some(required("BOT_UNPACK_DIR")),
        nav_pack: Some(required("WORLD_NAV_PACK")),
        ..ProfileOptions::default()
    };
    let profile = options
        .resolve_preset(None)
        .unwrap()
        .bind_runtime()
        .unwrap();
    let template = SharedClientTemplate::load(Arc::clone(&profile)).unwrap();
    (profile, template)
}

fn prepare(
    profile: &crate::ServerProfile,
    template: &SharedClientTemplate,
    name: &str,
    hp: u8,
    setup_path: PathBuf,
) -> Rig {
    let serial = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let mut client = template
        .prepare_client((serial % 1_000_000_000) as i32, true)
        .unwrap();
    client.draw = false;
    client.maininit();
    assert!(!client.error_loading);
    assert!(interact::login(&mut client, name, name, false));
    let mut rig = Rig {
        client,
        snapshot: GameSnapshot::new(),
        pump: host::Pump::new(),
        world: template.world().unwrap(),
        navs: Arc::new(crate::SharedMutex::new(HashMap::from([(
            name.into(),
            NavBot::default(),
        )]))),
        statuses: Arc::new(Mutex::new(Vec::new())),
        name: name.into(),
        members: profile.map_members(),
        was_ingame: false,
        frames: Vec::new(),
        last_recorded: 0,
        setup_path,
        setup_events: Vec::new(),
    };
    rig.until(150, false, |rig| {
        rig.snapshot.ingame() && rig.snapshot.attached() && rig.snapshot.scene_state() == 2
    });
    rig.send(|_, client| interact::mainland_hop(client));
    rig.cheat("getvar tutorial");
    rig.until(100, false, |rig| {
        rig.snapshot
            .chat_lines()
            .iter()
            .any(|line| line.text.contains("get tutorial: 1000"))
    });
    rig.relog();
    for (stat, value) in [
        ("attack", 40),
        ("strength", 40),
        ("defence", 40),
        ("hitpoints", i32::from(hp)),
        ("prayer", 1),
    ] {
        rig.cheat(&format!("setstat {stat} {value}"));
    }
    let data = api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap();
    for alias in [
        "rune_full_helm",
        "rune_chainbody",
        "rune_platelegs",
        "rune_kiteshield",
        "rune_scimitar",
    ] {
        let id = data.item_by_alias(alias).unwrap().id;
        if !rig
            .snapshot
            .equipment()
            .iter()
            .any(|item| item.def.id == id)
        {
            rig.cheat(&format!("give {alias} 1"));
            rig.until(30, false, |rig| {
                rig.snapshot
                    .inventory()
                    .iter()
                    .any(|item| item.def.id == id)
            });
            rig.send(|snapshot, client| {
                assert!(matches!(
                    Interactions::new(snapshot, client).wear(id),
                    interact::SendResult::Sent { .. }
                ))
            });
            rig.until(30, false, |rig| {
                rig.snapshot
                    .equipment()
                    .iter()
                    .any(|item| item.def.id == id)
            });
        }
    }
    rig.until(30, false, |rig| {
        let input = capture(
            &rig.snapshot,
            crate::admission::CaptureFlags {
                map_members: rig.members,
                off_debt: false,
            },
            rig.navs.lock().unwrap()[name].condition.current(),
            None,
        );
        input.hp == hp && input.hp_max == hp && input.defence == 40 && !input.missing_facts()
    });
    let input = capture(
        &rig.snapshot,
        crate::admission::CaptureFlags {
            map_members: rig.members,
            off_debt: false,
        },
        rig.navs.lock().unwrap()[name].condition.current(),
        None,
    );
    assert_eq!(input.worn_defence, [188, 202, 198, 190]);
    assert_eq!(
        input.food_len, 0,
        "no food or guard is credited in these cells"
    );
    rig
}

fn route(
    world: &NavWorld,
    snapshot: &GameSnapshot,
    members: bool,
    destination: WorldTile,
) -> Route {
    let (x, z, level) = snapshot.tile().unwrap();
    nav_planner::router::find_with(
        &world.collision,
        &world.graph,
        WorldTile { x, z, level },
        destination,
        FindOptions {
            zones: ZoneExempt::all(),
            ..FindOptions::default()
        },
        &WorldState::from_snapshot(snapshot).with_map_members(members),
    )
    .unwrap()
}

fn exercise(rig: &mut Rig, cell: Cell, receipt: &mut Value) {
    rig.tele(cell.origin);
    let route = Arc::new(route(
        &rig.world,
        &rig.snapshot,
        rig.members,
        cell.destination,
    ));
    let input = capture(
        &rig.snapshot,
        crate::admission::CaptureFlags {
            map_members: rig.members,
            off_debt: false,
        },
        rig.navs.lock().unwrap()[&rig.name].condition.current(),
        None,
    );
    // An enforced check with no zone grant, as before the middle level's
    // `Inherit` mode was removed (it judged exactly like enforced `Avoid`).
    let admission = Admission::manual(
        crate::DangerDecision {
            policy: RiskPolicy::Avoid,
            enforce: true,
            ..crate::WalkGlobals::default().manual_decision(false)
        },
        input,
        1,
    );
    let assessment = assess(&route, &rig.world, &admission);
    super::log(Some(&rig.name), &assessment, false);
    *receipt = json!({"cell": cell.name, "account": rig.name, "engine": "127.0.0.1:47594",
        "origin": [cell.origin.x, cell.origin.z, cell.origin.level],
        "destination": [cell.destination.x, cell.destination.z, cell.destination.level],
        "seed_hp": cell.hp, "input": format!("{input:?}"),
        "verdict": format!("{:?}", assessment.verdict), "bound": assessment.bound,
        "reason": assessment.reason,
        "route": format!("{route:?}"), "deaths": 0});
    if matches!(cell.mode, Mode::Refuse) {
        assert_eq!(assessment.verdict, Verdict::Unsurvivable);
        assert!(!permits(&route, &rig.world, &admission, &assessment));
        assert!(
            (assessment.bound - 0.152).abs() < 0.05,
            "White Wolf Mountain bound drift"
        );
        receipt["route_armed"] = json!(false);
        receipt["refusal"] = json!(format!("{:?}", super::verdict_refusal(assessment.verdict)));
        return;
    }
    assert_eq!(
        assessment.verdict,
        Verdict::Survivable,
        "{}",
        assessment.reason
    );
    assert!(assessment.bound <= script::combat::risk::consts::DEATH_BOUND);
    assert!(permits(&route, &rig.world, &admission, &assessment));
    {
        let mut navs = rig.navs.lock().unwrap();
        let bot = navs.get_mut(&rig.name).unwrap();
        bot.route = Some(Arc::clone(&route));
        bot.requested_route = Some((cell.destination, 0, false, false, false, ZoneExempt::NONE));
        bot.route_generation = 1;
        bot.route_request_id = 1;
        bot.walk_request_id = 1;
        bot.admission = Some(Box::new(admission));
        bot.assessment = Some(assessment);
        bot.admission_pending = true;
    }
    let start = rig.snapshot.tick();
    let watchdog = Instant::now() + Duration::from_secs(1200);
    loop {
        rig.frame(true);
        let hp = rig.navs.lock().unwrap()[&rig.name].condition.published().hp;
        if hp == 0 {
            receipt["deaths"] = json!(1);
            panic!("death observed during the accepted walk");
        }
        let refusal = rig.navs.lock().unwrap()[&rig.name]
            .risk_refusal
            .as_deref()
            .map(|(_, refusal)| refusal.clone());
        if let Some(refusal) = refusal {
            receipt["refusal_tick"] = json!(rig.snapshot.tick());
            receipt["refusal"] = json!(format!("{refusal:?}"));
            panic!("unexpected live refusal {refusal:?}");
        }
        if rig.snapshot.tile()
            == Some((
                cell.destination.x,
                cell.destination.z,
                cell.destination.level,
            ))
        {
            receipt["arrived"] = json!(true);
            break;
        }
        assert!(
            rig.snapshot.tick().saturating_sub(start) <= 1800,
            "walk exceeded observed-tick budget"
        );
        assert!(Instant::now() < watchdog, "walk watchdog expired");
        std::thread::sleep(Duration::from_millis(20));
    }
    receipt["arrival_hp"] = json!(rig.navs.lock().unwrap()[&rig.name].condition.published().hp);
}

fn save(directory: &Path, rig: &Rig, receipt: &mut Value, log_start: usize) {
    receipt["frames"] = json!(rig.frames);
    receipt["nav_logs"] = json!(LOGS.0.lock().unwrap()[log_start..].to_vec());
    receipt["setup_events"] = json!(rig.setup_events);
    std::fs::write(
        directory.join("receipt.json"),
        serde_json::to_vec_pretty(receipt).unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "requires LIVE=1, Engine L 47594/3080, isolated cache/unpack, WORLD_NAV_PACK, owned BOT_LIVE_NAME_PREFIX, LIVE_EVIDENCE_DIR"]
fn probability_admission_engine_l() {
    assert_eq!(std::env::var("LIVE").as_deref(), Ok("1"));
    assert_eq!(std::env::var("BOT_CPU").as_deref(), Ok("1"));
    let prefix = std::env::var("BOT_LIVE_NAME_PREFIX").expect("owned account prefix");
    assert!(!prefix.is_empty() && prefix.len() <= 4);
    INSTALL.call_once(|| assert!(api::hostlog::install_sink(&LOGS)));
    let directory = PathBuf::from(std::env::var_os("LIVE_EVIDENCE_DIR").unwrap());
    let (profile, template) = template();
    let account_file = directory.join("accounts.json");
    let names: Vec<String> = if account_file.exists() {
        serde_json::from_slice(&std::fs::read(&account_file).unwrap()).unwrap()
    } else {
        let names = crate::mint_live_names(1);
        std::fs::write(&account_file, serde_json::to_vec_pretty(&names).unwrap()).unwrap();
        names
    };
    let [name] = names.as_slice() else {
        panic!("probability cells require one owned account")
    };
    assert!(names
        .iter()
        .all(|name| name.starts_with(&prefix) && name.len() <= 12));
    let cells = [
        Cell {
            name: "rock_crabs_to_seers_bank",
            origin: tile(2704, 3726),
            destination: tile(2725, 3492),
            hp: 40,
            mode: Mode::Arrive,
        },
        Cell {
            name: "observatory_moss_giants",
            origin: tile(2438, 3185),
            destination: tile(2552, 3574),
            hp: 40,
            mode: Mode::Arrive,
        },
        Cell {
            name: "white_wolf_mountain_hp40",
            origin: tile(2893, 3429),
            destination: tile(2809, 3436),
            hp: 40,
            mode: Mode::Refuse,
        },
        Cell {
            name: "white_wolf_mountain_hp56",
            origin: tile(2893, 3429),
            destination: tile(2809, 3436),
            hp: 56,
            mode: Mode::Arrive,
        },
    ];
    let selected = std::env::var("P1C_LIVE_CELLS").ok().map(|value| {
        let names: Vec<_> = value.split(',').map(str::to_owned).collect();
        assert!(!names.is_empty());
        for name in &names {
            assert!(
                cells.iter().any(|cell| cell.name == name),
                "unknown P1-C live cell: {name}"
            );
        }
        names
    });
    let mut failed = Vec::new();
    for cell in cells {
        if selected
            .as_ref()
            .is_some_and(|names| !names.iter().any(|name| name == cell.name))
        {
            continue;
        }
        let cell_dir = directory.join(cell.name);
        std::fs::create_dir_all(&cell_dir).unwrap();
        let log_start = LOGS.0.lock().unwrap().len();
        let mut rig = prepare(
            &profile,
            &template,
            name,
            cell.hp,
            cell_dir.join("setup.json"),
        );
        let mut receipt = json!({"cell":cell.name, "account":name});
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exercise(&mut rig, cell, &mut receipt)
        }));
        receipt["passed"] = json!(result.is_ok());
        save(&cell_dir, &rig, &mut receipt, log_start);
        if result.is_err() {
            failed.push(cell.name);
        }
        // The acceptance receipt ends before cleanup. Keep our own account
        // clear of aggro, then let content's 16-tick combat logout guard expire.
        rig.tele(tile(3222, 3218));
        let cleanup_start = rig.snapshot.tick();
        rig.until(24, false, |rig| {
            rig.snapshot.tick().saturating_sub(cleanup_start) >= 17
        });
        rig.logout_clean();
    }
    assert!(failed.is_empty(), "failed P1-C live cells: {failed:?}");
}
