//! Engine-A cells for the idle slot's condition, with no script owner.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use api::condition::{BotCondition, PoisonState, SessionMark, UNKNOWN_SETTLE_EDGES};
use api::interact::{self, ActionSpec, Interactions, OpTarget, SendResult};
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::router::FindOptions;
use nav_planner::zones::ZoneExempt;
use nav_planner::WorldState;
use parking_lot::Mutex;
use script::native::RiskPolicy;
use vault::{Profile, ProfileSettings};

use super::admission::{assess, capture, log, Admission};
use super::bank_core_live::{self, Cell, Prep};
use super::{run_with_template, SharedClientTemplate};

#[derive(Clone, Copy)]
enum Manual {
    Poison,
    Drink(i32),
    Open,
    Deposit(i32),
}

#[derive(Default)]
struct Live {
    snapshot: GameSnapshot,
    pump: host::Pump,
    action: Option<Manual>,
    sent: Option<bool>,
    frame: u64,
    previous_line: bool,
    edge_line_visible_before: bool,
    tick: u32,
    player_info_generation: u64,
    npc_info_generation: u64,
    npc_rows_coherent: bool,
}

impl Live {
    fn observe(&mut self, client: &client::client::Client) {
        // Preparation relogs. Use the condition owner's session-local clock.
        let drain = self.pump.drain_client(client);
        host::publish_snapshot(&mut self.snapshot, client, drain);
        self.player_info_generation = client.gens.player_info;
        self.npc_info_generation = client.gens.npc_info;
        self.npc_rows_coherent = drain.npc_rows_coherent;
    }
}

const ORDINARY_ANTIPOISON_IMMUNITY_TICKS: u32 = 120;
const SUPER_ANTIPOISON_IMMUNITY_TICKS: u32 = 570;

struct PoisonOracle {
    deposit: bool,
    immunity_ticks: u32,
    since: Option<u32>,
    marks: Vec<(u32, u8)>,
    last_mark: Option<u16>,
    last_tick: Option<u32>,
    immune_origin: Option<u32>,
    dose_drop_deadline: Option<u32>,
}

impl PoisonOracle {
    fn new(deposit: bool, immunity_ticks: u32) -> Self {
        Self {
            deposit,
            immunity_ticks,
            since: None,
            marks: Vec::new(),
            last_mark: None,
            last_tick: None,
            immune_origin: None,
            dose_drop_deadline: None,
        }
    }

    fn observe(
        &mut self,
        tick: u32,
        condition: BotCondition,
        drink_line: bool,
        dose_held: bool,
    ) -> Result<bool, String> {
        let elapsed = self
            .last_tick
            .map_or(1, |previous| tick.saturating_sub(previous));
        self.last_tick = Some(tick);
        if condition.hp == 0 {
            return Err(format!("death at tick {tick}"));
        }
        if let PoisonState::Onset { since, q, .. } = condition.poison {
            if self.since.is_none() {
                if q != Some(11) {
                    return Err(format!(
                        "wrong onset at tick {tick}: {:?}",
                        condition.poison
                    ));
                }
                self.since = Some(u32::from(since));
            }
        }
        if let PoisonState::Poisoned {
            per_tick,
            last_mark,
            hit_since_mark,
        } = condition.poison
        {
            if self.last_mark != Some(last_mark) {
                self.last_mark = Some(last_mark);
                self.marks.push((tick, per_tick));
                if hit_since_mark {
                    return Err(format!("unexpected ordinary hit after mark at {tick}"));
                }
                if !self.deposit {
                    let expected = [6, 6, 5];
                    if self.marks.len() > expected.len()
                        || per_tick != expected[self.marks.len() - 1]
                    {
                        return Err(format!("wrong poison fires: {:?}", self.marks));
                    }
                    if self.marks.len() == 1
                        && !self
                            .since
                            .is_some_and(|since| tick >= since + 30 && tick <= since + 32)
                    {
                        return Err(format!(
                            "timer-phase-uncontrolled: since={:?}, first={tick}",
                            self.since
                        ));
                    }
                    if self.marks.len() > 1 && tick - self.marks[self.marks.len() - 2].0 != 30 {
                        return Err(format!("poison fire interval is not 30: {:?}", self.marks));
                    }
                }
            }
        }
        if let Some(deadline) = self.dose_drop_deadline {
            if tick >= deadline && dose_held {
                return Err(format!(
                    "dose still held at tick {tick} (deadline {deadline})"
                ));
            }
            if !dose_held {
                self.dose_drop_deadline = None;
            }
        }
        if let PoisonState::Immune { .. } = condition.poison {
            if !drink_line {
                return Err(format!("immunity lacks matching drink at {tick}"));
            }
            if self.immune_origin.is_none() {
                self.immune_origin = Some(tick.saturating_sub(elapsed.max(1) - 1));
                // anti_poison.rs2:5-9 changes the slot in the drink cycle.
                // Player.ts:2304-2306 sends the message immediately
                // (NetworkPlayer.ts:221-226). World.ts:1108-1116 then
                // sends PLAYER_INFO before inventory, so the dose must be
                // gone at the first sample at or after the next tick.
                if dose_held {
                    self.dose_drop_deadline = Some(tick + 1);
                }
            } else if dose_held && self.dose_drop_deadline.is_none() {
                return Err(format!("dose held again during immunity at {tick}"));
            }
        }
        if let Some(origin) = self.immune_origin {
            let expected = if tick <= origin + self.immunity_ticks {
                PoisonState::Immune {
                    until_lower: (origin + self.immunity_ticks) as u16,
                }
            } else {
                PoisonState::Clear
            };
            if condition.poison != expected {
                return Err(format!(
                    "wrong immunity at {tick}: expected {expected:?}, got {:?}",
                    condition.poison
                ));
            }
            if !self.deposit
                && tick > origin + self.immunity_ticks.min(ORDINARY_ANTIPOISON_IMMUNITY_TICKS)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn deposited(&self, condition: BotCondition, drink_line: bool) -> Result<(), String> {
        if condition.cures.antipoison != 0
            || drink_line
            || !matches!(
                condition.poison,
                PoisonState::Onset { .. } | PoisonState::Poisoned { .. }
            )
        {
            return Err(format!(
                "deposit incorrectly credited a cure: {:?}",
                condition.poison
            ));
        }
        Ok(())
    }
}

/// The evidence directory, minted account and shared client of one Engine-A cell.
struct CellSetup {
    account: String,
    evidence: PathBuf,
    template: Arc<SharedClientTemplate>,
}

fn setup_cell(label: &str) -> CellSetup {
    assert_eq!(std::env::var("LIVE").as_deref(), Ok("1"));
    let root = PathBuf::from(std::env::var_os("LIVE_EVIDENCE_DIR").expect("LIVE_EVIDENCE_DIR"));
    let account = super::mint_live_names(1).pop().unwrap();
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let evidence = root.join(format!("{label}_{account}_utc-{epoch}Z"));
    let scratch = evidence.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let profile = bank_core_live::live_profile(&scratch)
        .unwrap()
        .resolve_preset(None)
        .and_then(|profile| profile.bind_runtime())
        .unwrap();
    assert!(
        profile.map_members(),
        "HARNESS PREREQUISITE: map_members = true is required by poison.rs2:7-10"
    );
    assert_eq!(profile.client().game_host(), "127.0.0.1");
    let template = SharedClientTemplate::load(profile).unwrap();
    CellSetup {
        account,
        evidence,
        template,
    }
}

fn run_condition_cell(super_dose: bool, deposit: bool) {
    let label = if deposit {
        "l-cond-deposit"
    } else if super_dose {
        "l-cond-poison-super"
    } else {
        "l-cond-poison-ordinary"
    };
    let CellSetup {
        account,
        evidence,
        template,
    } = setup_cell(label);
    let seed: &'static [&'static str] = if super_dose {
        &["setstat hitpoints 60", "give 1dose2antipoison 1"]
    } else {
        &["setstat hitpoints 60", "give 1doseantipoison 1"]
    };
    let id = if super_dose { 185 } else { 179 };
    let prep = Arc::new(Mutex::new(Cell::new(
        Duration::from_secs(240),
        seed,
        |snapshot| {
            snapshot
                .stats()
                .iter()
                .any(|stat| stat.index == 3 && stat.effective == 60)
                && snapshot
                    .inventory()
                    .iter()
                    .any(|item| matches!(item.def.id, 179 | 185))
        },
        &[179, 185],
        serde_json::json!({ "scenario": label }),
        |_| false,
        evidence.clone(),
    )));
    let started = prep.lock().preparation_started;
    let live = Arc::new(Mutex::new(Live::default()));
    let frame_prep = Arc::clone(&prep);
    let frame_live = Arc::clone(&live);
    let frame_account = account.clone();
    let play = run_with_template(
        template,
        true,
        vec![Profile {
            username: account.clone(),
            password: account.clone().into(),
            uid: 274_279_111,
            settings: ProfileSettings::default(),
        }],
        |_| (None, None),
        move |client, _, _| {
            bank_core_live::frame(client, &frame_prep, &frame_account);
            let mut live = frame_live.lock();
            live.observe(client);
            let tick = live.snapshot.tick();
            if tick != live.tick {
                live.edge_line_visible_before = live.previous_line;
                live.tick = tick;
            }
            live.previous_line = live
                .snapshot
                .chat_lines()
                .iter()
                .any(|line| line.text == "You have been poisoned!");
            live.frame += 1;
            if let Some(action) = live.action.take() {
                let snapshot = &live.snapshot;
                let sent = match action {
                    Manual::Poison => {
                        // Engine A's [debugproc,poison] uses the configured "~" prefix.
                        interact::cheat(client, "~poison 27") == client::CheatSend::Sent
                    }
                    Manual::Open => matches!(
                        Interactions::new(snapshot, client).open_nearest_booth(),
                        SendResult::Sent { .. }
                    ),
                    Manual::Drink(id) | Manual::Deposit(id) => {
                        let deposit = matches!(action, Manual::Deposit(_));
                        let rows = if deposit {
                            snapshot.bank_side()
                        } else {
                            snapshot.inventory()
                        };
                        rows.iter()
                            .find(|item| item.def.id == id)
                            .is_some_and(|item| {
                                matches!(
                                    Interactions::new(snapshot, client).interact(
                                        OpTarget::Item(item),
                                        ActionSpec::Label(
                                            if deposit { "Deposit 1" } else { "Drink" }.into()
                                        )
                                    ),
                                    SendResult::Sent { .. }
                                )
                            })
                    }
                };
                live.sent = Some(sent);
            }
        },
    )
    .unwrap();
    let mut login_ready = false;
    let mut ready_tick = None;
    let mut seed_tick = None;
    let mut oracle = PoisonOracle::new(
        deposit,
        if super_dose {
            SUPER_ANTIPOISON_IMMUNITY_TICKS
        } else {
            ORDINARY_ANTIPOISON_IMMUNITY_TICKS
        },
    );
    let mut drink_requested = false;
    let mut open_requested = false;
    let mut deposit_requested = false;
    let mut seen_tick = None;
    let mut rows = Vec::new();
    let mut failure = None;
    let mut passed = false;
    loop {
        bank_core_live::check_prerequisites(&play, &account, started, &mut login_ready, &prep);
        if started.elapsed() > Duration::from_secs(360) {
            failure = Some("watchdog: cell did not reach its observed-tick verdict".to_owned());
            break;
        }
        let status = play
            .statuses()
            .into_iter()
            .find(|status| status.username == account);
        let mut live = live.lock();
        if live.sent.take() == Some(false) {
            failure = Some("manual fixture action was refused".to_owned());
            break;
        }
        if prep.lock().phase != Prep::Ready {
            drop(live);
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let Some(status) = status else {
            continue;
        };
        let tick = live.snapshot.tick();
        if status.condition.tick != tick || seen_tick == Some(tick) {
            drop(live);
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        seen_tick = Some(tick);
        let condition: BotCondition = status.condition;
        assert!(
            play.script_native_run(&account).is_none(),
            "this cell must have no script"
        );
        let ready = *ready_tick.get_or_insert(tick);
        let drink_line = live
            .snapshot
            .chat_lines()
            .iter()
            .any(|line| line.text == "You drink some of your antipoison potion.");
        rows.push(serde_json::json!({
            "tick": tick,
            "condition": { "tick": condition.tick, "hp": condition.hp, "poison": format!("{:?}", condition.poison), "cures": format!("{:?}", condition.cures) },
            "line_visible_before_edge": live.edge_line_visible_before,
            "raw_chat": live.snapshot.chat_lines().iter().map(|line| serde_json::json!({ "sequence": line.sequence, "text": line.text })).collect::<Vec<_>>(),
            "raw_hitmarks": live.snapshot.hitmarks().map(|marks| marks.marks.iter().map(|mark| serde_json::json!({ "kind": mark.kind, "value": mark.value, "cycle": mark.cycle, "loop_cycle": marks.loop_cycle })).collect::<Vec<_>>()),
            "player_info_generation": live.player_info_generation,
            "npc_info_generation": live.npc_info_generation,
            "npc_rows_coherent": live.npc_rows_coherent,
            "drink_line": drink_line,
            "held": live.snapshot.inventory().iter().filter(|item| item.def.id == id).map(|item| item.count).sum::<i32>(),
            "bank_open": live.snapshot.bank_component_id() >= 0,
            "native_run": null
        }));
        let dose_held = live
            .snapshot
            .inventory()
            .iter()
            .any(|item| item.def.id == id);
        match oracle.observe(tick, condition, drink_line, dose_held) {
            Ok(true) => {
                passed = true;
                break;
            }
            Ok(false) => {}
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
        if seed_tick.is_none() && tick.saturating_sub(ready) >= 31 {
            seed_tick = Some(tick);
            live.action = Some(Manual::Poison);
        }
        if deposit && oracle.since.is_some() {
            if !open_requested {
                live.action = Some(Manual::Open);
                open_requested = true;
            } else if !deposit_requested
                && live
                    .snapshot
                    .bank_side()
                    .iter()
                    .any(|item| item.def.id == id)
            {
                live.action = Some(Manual::Deposit(id));
                deposit_requested = true;
            } else if deposit_requested && condition.cures.antipoison == 0 {
                match oracle.deposited(condition, drink_line) {
                    Ok(()) => passed = true,
                    Err(error) => failure = Some(error),
                }
                break;
            }
        } else if !deposit && oracle.marks.len() >= 3 && !drink_requested {
            live.action = Some(Manual::Drink(id));
            drink_requested = true;
        }
        if seed_tick.is_some_and(|seed| tick.saturating_sub(seed) > if deposit { 60 } else { 260 })
        {
            failure = Some(format!("observed-tick deadline at {tick}"));
            break;
        }
        drop(live);
        std::thread::sleep(Duration::from_millis(50));
    }
    let receipt = serde_json::json!({ "scenario": label, "account": account, "map_members": true, "no_script": true, "ready_tick": ready_tick, "seed_tick": seed_tick, "since": oracle.since, "marks": oracle.marks, "immune_origin": oracle.immune_origin, "passed": passed, "failure": failure, "frames": rows });
    std::fs::write(
        evidence.join("receipt.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();
    println!(
        "{} {label}: {}",
        if passed { "PASS" } else { "FAIL" },
        evidence.join("receipt.json").display()
    );
    assert!(passed, "{failure:?}; evidence={}", evidence.display());
}

/// One observed condition fact of the cell's account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SettleFrame {
    tick: u32,
    poison: PoisonState,
    remaining: Option<u8>,
}

/// Check the last `Unknown` to `Clear` transition against the content boundary:
/// the window's first frame shows all 31 edges owed, each later frame owes one
/// fewer per observed tick, edge 30 is `Unknown` with one edge owed, and edge 31
/// is `Clear`. Returns the window's first tick and the tick of `Clear`.
fn judge_unknown_settle(frames: &[SettleFrame]) -> Result<Option<(u32, u32)>, String> {
    let Some(clear) = frames
        .windows(2)
        .rposition(|pair| {
            matches!(pair[0].poison, PoisonState::Unknown { .. })
                && pair[1].poison == PoisonState::Clear
        })
        .map(|index| index + 1)
    else {
        return Ok(None);
    };
    // A window first seen part way through proves nothing about its edges.
    let Some(first) = frames[..clear]
        .iter()
        .rposition(|frame| frame.remaining == Some(UNKNOWN_SETTLE_EDGES))
    else {
        return Ok(None);
    };
    let origin = frames[first].tick;
    for frame in &frames[first..clear] {
        let owed = UNKNOWN_SETTLE_EDGES.saturating_sub((frame.tick - origin) as u8);
        if !matches!(frame.poison, PoisonState::Unknown { .. })
            || frame.remaining != Some(owed)
            || frame.tick - origin >= u32::from(UNKNOWN_SETTLE_EDGES)
        {
            return Err(format!(
                "frame {frame:?} breaks the count from tick {origin}"
            ));
        }
    }
    let before = frames[clear - 1];
    let cleared = frames[clear];
    if before.tick != origin + u32::from(UNKNOWN_SETTLE_EDGES) - 1 || before.remaining != Some(1) {
        return Err(format!(
            "edge 30 was not observed as Unknown with one edge owed: {before:?} (window from {origin})"
        ));
    }
    if cleared.tick != origin + u32::from(UNKNOWN_SETTLE_EDGES) || cleared.remaining.is_some() {
        return Err(format!(
            "Clear is not at edge 31: {cleared:?} (window from {origin})"
        ));
    }
    Ok(Some((origin, cleared.tick)))
}

/// Check the real admission `nav` lines of the settled window: each edge
/// before `clear_tick` shows the account's poison as `Unknown`, and the line of
/// the `Clear` edge itself shows `Clear`.
fn judge_nav_lines(lines: &[(u32, String)], clear_tick: u32) -> Result<(), String> {
    let at = |tick: u32| lines.iter().find(|(line_tick, _)| *line_tick == tick);
    let Some((_, cleared)) = at(clear_tick) else {
        return Err(format!("no nav line at the Clear edge {clear_tick}"));
    };
    if !cleared.contains("poison=Clear ") {
        return Err(format!("the Clear edge's nav line is not Clear: {cleared}"));
    }
    let Some((_, before)) = at(clear_tick - 1) else {
        return Err(format!("no nav line at edge 30, tick {}", clear_tick - 1));
    };
    if !before.contains("poison=Unknown") {
        return Err(format!("edge 30's nav line is not Unknown: {before}"));
    }
    if let Some((tick, line)) = lines
        .iter()
        .find(|(tick, line)| *tick < clear_tick && !line.contains("poison=Unknown"))
    {
        return Err(format!("tick {tick} settled early: {line}"));
    }
    Ok(())
}

/// The cell thread's own `nav` lines: the product's `admission::log` output.
struct NavLines {
    thread: OnceLock<ThreadId>,
    lines: parking_lot::Mutex<Vec<String>>,
}

static NAV_LINES: NavLines = NavLines {
    thread: OnceLock::new(),
    lines: parking_lot::Mutex::new(Vec::new()),
};

impl api::hostlog::Sink for NavLines {
    fn record(&self, record: &api::hostlog::Record<'_>) {
        if matches!(record.source, api::hostlog::Source::Nav)
            && self.thread.get() == Some(&std::thread::current().id())
            && record.message.starts_with("risk=")
        {
            self.lines.lock().push(record.message.to_owned());
        }
    }
}

/// A short real route from the account's tile, found by the router.
fn nearby_route(
    world: &nav_planner::world::NavWorld,
    from: WorldTile,
    state: &WorldState,
) -> Option<nav_planner::router::Route> {
    [
        (8, 0),
        (-8, 0),
        (0, 8),
        (0, -8),
        (12, 0),
        (-12, 0),
        (0, 12),
        (0, -12),
        (5, 5),
        (-5, -5),
    ]
    .into_iter()
    .find_map(|(dx, dz)| {
        nav_planner::router::find_with(
            &world.collision,
            &world.graph,
            from,
            WorldTile {
                x: from.x + dx,
                z: from.z + dz,
                level: from.level,
            },
            FindOptions {
                zones: ZoneExempt::all(),
                ..FindOptions::default()
            },
            state,
        )
        .ok()
    })
}

/// L-UNKNOWN-NONE: a logged-in account with no poison and no script leaves
/// `Unknown` on exactly the 31st clean `PLAYER_INFO` edge, with no click used
/// to settle the window. Its observer facts show it, and so does the real
/// admission of a walk requested on every edge once the cell is ready: the
/// `nav` line of edge 30 shows `poison=Unknown` and edge 31's shows
/// `poison=Clear`.
fn run_unknown_none_cell() {
    let label = "l-unknown-none";
    let CellSetup {
        account,
        evidence,
        template,
    } = setup_cell(label);
    let prep = Arc::new(Mutex::new(Cell::new(
        Duration::from_secs(240),
        &["setstat hitpoints 60"],
        |snapshot| {
            snapshot
                .stats()
                .iter()
                .any(|stat| stat.index == 3 && stat.effective == 60)
        },
        &[],
        serde_json::json!({ "scenario": label }),
        |_| false,
        evidence.clone(),
    )));
    let started = prep.lock().preparation_started;
    let live = Arc::new(Mutex::new(Live::default()));
    let frame_prep = Arc::clone(&prep);
    let frame_live = Arc::clone(&live);
    let frame_account = account.clone();
    NAV_LINES.thread.set(std::thread::current().id()).unwrap();
    assert!(
        api::hostlog::install_sink(&NAV_LINES),
        "the cell needs the process hostlog sink for the nav line"
    );
    let play = run_with_template(
        template,
        true,
        vec![Profile {
            username: account.clone(),
            password: account.clone().into(),
            uid: 274_279_111,
            settings: ProfileSettings::default(),
        }],
        |_| (None, None),
        move |client, _, _| {
            bank_core_live::frame(client, &frame_prep, &frame_account);
            frame_live.lock().observe(client);
        },
    )
    .unwrap();
    let world = play.world().expect("the cell needs the navigation world");
    let members = play.map_members();
    let mut route: Option<(WorldTile, nav_planner::router::Route)> = None;
    let mut nav_lines: Vec<(u32, String)> = Vec::new();
    let mut login_ready = false;
    let mut ready_tick = None;
    let mut frames: Vec<SettleFrame> = Vec::new();
    let mut verdict = None;
    let mut failure = None;
    loop {
        bank_core_live::check_prerequisites(&play, &account, started, &mut login_ready, &prep);
        if started.elapsed() > Duration::from_secs(360) {
            failure = Some("watchdog: no settled Unknown window was observed".to_owned());
            break;
        }
        let Some(status) = play
            .statuses()
            .into_iter()
            .find(|status| status.username == account)
        else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let condition: BotCondition = status.condition;
        let (snapshot_tick, tile_and_state, input) = {
            let live = live.lock();
            let tile = live
                .snapshot
                .tile()
                .map(|(x, z, level)| WorldTile { x, z, level });
            (
                live.snapshot.tick(),
                tile.map(|tile| {
                    (
                        tile,
                        WorldState::from_snapshot(&live.snapshot).with_map_members(members),
                    )
                }),
                capture(
                    &live.snapshot,
                    members,
                    Some(&condition),
                    false,
                    Some(&world),
                ),
            )
        };
        if status.ingame
            && condition.session == SessionMark::Live
            && condition.tick == snapshot_tick
            && frames.last().is_none_or(|last| last.tick != condition.tick)
        {
            frames.push(SettleFrame {
                tick: condition.tick,
                poison: condition.poison,
                remaining: condition.poison_window.map(|window| window.remaining),
            });
            if prep.lock().phase == Prep::Ready {
                // The real admission of a walk on this edge, as the product
                // logs it: its input carries the fact the host published.
                if let Some((tile, state)) = tile_and_state {
                    if route.as_ref().is_none_or(|(from, _)| *from != tile) {
                        route = nearby_route(&world, tile, &state).map(|found| (tile, found));
                    }
                    if let Some((_, route)) = &route {
                        let admission = Admission::manual(
                            crate::DangerDecision {
                                policy: RiskPolicy::Avoid,
                                enforce: true,
                                ..crate::WalkGlobals::default().manual_decision(false)
                            },
                            input,
                            1,
                        );
                        let assessment = assess(route, &world, &admission);
                        log(Some(&account), &assessment, false);
                        let line = NAV_LINES.lines.lock().pop();
                        if let Some(line) = line {
                            nav_lines.push((condition.tick, line));
                        }
                    }
                }
                let ready = *ready_tick.get_or_insert(condition.tick);
                if condition.tick.saturating_sub(ready) > 90 {
                    failure = Some(format!(
                        "no Unknown to Clear transition within 90 ticks of Ready: {:?}",
                        frames.last()
                    ));
                    break;
                }
            }
            if !matches!(
                condition.poison,
                PoisonState::Unknown { .. } | PoisonState::Clear
            ) {
                failure = Some(format!("unexpected poison state {:?}", condition.poison));
                break;
            }
            if condition.poison == PoisonState::Clear
                && frames.len() > 1
                && matches!(frames[frames.len() - 2].poison, PoisonState::Unknown { .. })
            {
                match judge_unknown_settle(&frames) {
                    Ok(Some(window)) => {
                        match judge_nav_lines(&nav_lines, window.1) {
                            Ok(()) => verdict = Some(window),
                            Err(error) => failure = Some(error),
                        }
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
        }
        assert!(
            play.script_native_run(&account).is_none(),
            "this cell must have no script"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let passed = verdict.is_some();
    let receipt = serde_json::json!({
        "scenario": label,
        "account": account,
        "map_members": true,
        "no_script": true,
        "unknown_settle_edges": UNKNOWN_SETTLE_EDGES,
        "window_first_tick": verdict.map(|window| window.0),
        "clear_tick": verdict.map(|window| window.1),
        "ready_tick": ready_tick,
        "passed": passed,
        "failure": failure,
        "nav_lines": nav_lines.iter().map(|(tick, line)| serde_json::json!({
            "tick": tick,
            "line": line,
        })).collect::<Vec<_>>(),
        "frames": frames.iter().map(|frame| serde_json::json!({
            "tick": frame.tick,
            "poison": format!("{:?}", frame.poison),
            "remaining": frame.remaining,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(
        evidence.join("receipt.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();
    println!(
        "{} {label}: {}",
        if passed { "PASS" } else { "FAIL" },
        evidence.join("receipt.json").display()
    );
    assert!(passed, "{failure:?}; evidence={}", evidence.display());
}

#[test]
#[ignore = "requires LIVE=1 and Engine A fixture paths"]
fn live_condition_poison_ordinary_no_script() {
    run_condition_cell(false, false);
}

#[test]
#[ignore = "requires LIVE=1 and Engine A fixture paths"]
fn live_condition_poison_super_no_script() {
    run_condition_cell(true, false);
}

#[test]
#[ignore = "requires LIVE=1 and Engine A fixture paths"]
fn live_condition_deposit_no_script() {
    run_condition_cell(false, true);
}

#[test]
#[ignore = "requires LIVE=1 and Engine A fixture paths"]
fn live_unknown_none_no_script() {
    run_unknown_none_cell();
}

mod oracle_tests {
    use super::*;

    fn condition(poison: PoisonState) -> BotCondition {
        BotCondition {
            hp: 60,
            hp_max: 60,
            hp_known: true,
            poison,
            ..BotCondition::default()
        }
    }

    fn onset(q: u8, latched: bool) -> BotCondition {
        condition(PoisonState::Onset {
            since: 100,
            q: latched.then_some(q),
            hit_since_line: false,
        })
    }

    fn mark(tick: u32, value: u8, refreshed: bool) -> BotCondition {
        condition(PoisonState::Poisoned {
            per_tick: value,
            last_mark: tick as u16,
            hit_since_mark: refreshed,
        })
    }

    fn before_drink(immunity_ticks: u32) -> PoisonOracle {
        let mut oracle = PoisonOracle::new(false, immunity_ticks);
        assert_eq!(oracle.observe(100, onset(11, true), false, true), Ok(false));
        for (tick, value) in [(130, 6), (160, 6), (190, 5)] {
            assert_eq!(
                oracle.observe(tick, mark(tick, value, false), false, true),
                Ok(false)
            );
        }
        oracle
    }

    #[test]
    fn live_observer_relog_keeps_condition_stamp_comparable() {
        use client::client::{Client, ClientConfig, ClientPlayer};

        let mut client = Client::new(ClientConfig {
            host: "127.0.0.1".into(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        });
        client.ingame = true;
        client.local_player = Some(ClientPlayer::at(1, 1));
        client.gens.player = 1;
        client.gens.player_info = 1;
        client.gens.npc_info = 1;
        let mut live = Live::default();
        live.observe(&client);
        assert_eq!(live.snapshot.tick(), 1);

        client.ingame = false;
        live.observe(&client);
        client.ingame = true;
        client.gens.player += 1;
        client.gens.player_info += 1;
        client.gens.npc_info += 1;
        live.observe(&client);
        assert_eq!(
            live.snapshot.tick(),
            1,
            "the relogged observer must use the condition's new session clock"
        );
        live.observe(&client);
        assert_eq!(live.snapshot.tick(), 1, "a quiet frame is not a game tick");
        client.gens.player += 1;
        client.gens.player_info += 1;
        client.gens.npc_info += 1;
        live.observe(&client);
        assert_eq!(live.snapshot.tick(), 2);
    }

    #[test]
    fn condition_oracle_accepts_three_fires_and_exact_ordinary_credit() {
        let mut oracle = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        let immune = condition(PoisonState::Immune { until_lower: 311 });
        for tick in 191..=311 {
            assert_eq!(oracle.observe(tick, immune, true, false), Ok(false));
        }
        assert_eq!(
            oracle.observe(312, condition(PoisonState::Clear), true, false),
            Ok(true)
        );
    }

    #[test]
    fn condition_oracle_accepts_dose_drop_by_the_next_tick_sample() {
        let mut oracle = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        let immune = condition(PoisonState::Immune { until_lower: 311 });
        assert_eq!(oracle.observe(191, immune, true, true), Ok(false));
        for tick in 192..=311 {
            assert_eq!(oracle.observe(tick, immune, true, false), Ok(false));
        }
        assert_eq!(
            oracle.observe(312, condition(PoisonState::Clear), true, false),
            Ok(true)
        );
    }

    #[test]
    fn condition_oracle_accepts_super_credit_past_ordinary_expiry() {
        let mut oracle = before_drink(SUPER_ANTIPOISON_IMMUNITY_TICKS);
        let origin = 191;
        let immune = condition(PoisonState::Immune {
            until_lower: (origin + SUPER_ANTIPOISON_IMMUNITY_TICKS) as u16,
        });
        for tick in origin..=origin + ORDINARY_ANTIPOISON_IMMUNITY_TICKS {
            assert_eq!(oracle.observe(tick, immune, true, false), Ok(false));
        }
        assert_eq!(
            oracle.observe(
                origin + ORDINARY_ANTIPOISON_IMMUNITY_TICKS + 1,
                immune,
                true,
                false
            ),
            Ok(true)
        );

        let mut short_credit = before_drink(SUPER_ANTIPOISON_IMMUNITY_TICKS);
        assert!(short_credit
            .observe(
                origin,
                condition(PoisonState::Immune {
                    until_lower: (origin + ORDINARY_ANTIPOISON_IMMUNITY_TICKS) as u16,
                }),
                true,
                false,
            )
            .is_err());
    }

    #[test]
    fn condition_oracle_rejects_death_and_wrong_or_unlatched_onset() {
        for bad in [onset(3, true), onset(11, false), BotCondition::default()] {
            assert!(PoisonOracle::new(false, ORDINARY_ANTIPOISON_IMMUNITY_TICKS)
                .observe(100, bad, false, true)
                .is_err());
        }
    }

    #[test]
    fn condition_oracle_rejects_wrong_fire_phase_value_interval_and_refresh() {
        for (tick, value, refreshed) in [
            (129, 6, false),
            (133, 6, false),
            (130, 5, false),
            (130, 6, true),
        ] {
            let mut oracle = PoisonOracle::new(false, ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
            oracle.observe(100, onset(11, true), false, true).unwrap();
            assert!(oracle
                .observe(tick, mark(tick, value, refreshed), false, true)
                .is_err());
        }
        for (tick, value) in [(159, 6), (161, 6), (160, 5)] {
            let mut oracle = PoisonOracle::new(false, ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
            oracle.observe(100, onset(11, true), false, true).unwrap();
            oracle
                .observe(130, mark(130, 6, false), false, true)
                .unwrap();
            assert!(oracle
                .observe(tick, mark(tick, value, false), false, true)
                .is_err());
        }
    }

    #[test]
    fn condition_oracle_rejects_missing_drink_super_credit_and_early_or_late_expiry() {
        for (line, until) in [(false, 311), (true, 761)] {
            assert!(before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS)
                .observe(
                    191,
                    condition(PoisonState::Immune { until_lower: until }),
                    line,
                    false
                )
                .is_err());
        }
        let immune = condition(PoisonState::Immune { until_lower: 311 });
        let mut early = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        early.observe(191, immune, true, false).unwrap();
        assert!(early
            .observe(200, condition(PoisonState::Clear), true, false)
            .is_err());
        let mut late = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        late.observe(191, immune, true, false).unwrap();
        assert!(late.observe(312, immune, true, false).is_err());
    }

    #[test]
    fn condition_oracle_checks_dose_at_or_after_the_next_tick() {
        let immune = condition(PoisonState::Immune { until_lower: 311 });
        for tick in [192, 193] {
            let mut oracle = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
            assert_eq!(oracle.observe(191, immune, true, true), Ok(false));
            assert!(oracle.observe(tick, immune, true, true).is_err());
        }

        let mut skipped = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        assert_eq!(skipped.observe(191, immune, true, true), Ok(false));
        assert_eq!(skipped.observe(193, immune, true, false), Ok(false));
    }

    #[test]
    fn condition_oracle_rejects_a_dose_returning_during_immunity() {
        let immune = condition(PoisonState::Immune { until_lower: 311 });
        let mut oracle = before_drink(ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        assert_eq!(oracle.observe(191, immune, true, false), Ok(false));
        assert!(oracle.observe(192, immune, true, true).is_err());
    }

    #[test]
    fn condition_oracle_deposit_keeps_poison_and_rejects_cure_credit() {
        let oracle = PoisonOracle::new(true, ORDINARY_ANTIPOISON_IMMUNITY_TICKS);
        assert!(oracle.deposited(mark(130, 6, false), false).is_ok());
        assert!(oracle.deposited(onset(11, true), false).is_ok());
        for poison in [PoisonState::Clear, PoisonState::Immune { until_lower: 250 }] {
            assert!(oracle.deposited(condition(poison), false).is_err());
        }
        assert!(oracle.deposited(onset(11, true), true).is_err());
        let mut held = onset(11, true);
        held.cures.antipoison = 1;
        assert!(oracle.deposited(held, false).is_err());
    }

    fn frame(tick: u32, poison: PoisonState, remaining: Option<u8>) -> SettleFrame {
        SettleFrame {
            tick,
            poison,
            remaining,
        }
    }

    /// Edges `first..=first + 31` of a window that settles on edge 31.
    fn window(first: u32, through: u32) -> Vec<SettleFrame> {
        (0..=through)
            .map(|edge| {
                let poison = if edge < 31 {
                    PoisonState::Unknown {
                        since: first as u16,
                    }
                } else {
                    PoisonState::Clear
                };
                frame(first + edge, poison, (edge < 31).then(|| 31 - edge as u8))
            })
            .collect()
    }

    #[test]
    fn unknown_settle_judge_accepts_clear_exactly_on_edge_31() {
        assert_eq!(judge_unknown_settle(&window(500, 33)), Ok(Some((500, 531))));
    }

    #[test]
    fn unknown_settle_judge_rejects_clear_on_edge_30_or_32() {
        let mut early = window(500, 33);
        early.remove(30);
        early[30].tick = 530;
        assert!(judge_unknown_settle(&early).is_err());

        let mut late = window(500, 33);
        late.remove(31);
        late[31] = frame(532, PoisonState::Clear, None);
        late.insert(31, frame(531, PoisonState::Unknown { since: 500 }, Some(1)));
        assert!(judge_unknown_settle(&late).is_err());
    }

    #[test]
    fn unknown_settle_judge_restarts_from_the_last_owing_frame() {
        // A gap at edge 15 re-owes all 31 edges: Clear is at edge 46.
        let mut frames: Vec<SettleFrame> = window(500, 31)[..15].to_vec();
        frames.extend(window(515, 33));
        assert_eq!(judge_unknown_settle(&frames), Ok(Some((515, 546))));
    }

    fn nav(tick: u32, poison: &str) -> (u32, String) {
        (
            tick,
            format!("risk=Survivable bound=0.0 poison_test=NotNeeded poison={poison} own_clear=true compat_v1=false"),
        )
    }

    #[test]
    fn nav_judge_accepts_unknown_through_edge_30_then_clear() {
        let mut lines: Vec<_> = (12..32)
            .map(|tick| nav(tick, "Unknown { since: 0 }"))
            .collect();
        lines.push(nav(32, "Clear"));
        assert_eq!(judge_nav_lines(&lines, 32), Ok(()));
    }

    #[test]
    fn nav_judge_rejects_early_clear_missing_or_unsettled_lines() {
        let mut early: Vec<_> = (12..32)
            .map(|tick| nav(tick, "Unknown { since: 0 }"))
            .collect();
        early[10] = nav(22, "Clear");
        early.push(nav(32, "Clear"));
        assert!(judge_nav_lines(&early, 32).is_err());

        let unsettled: Vec<_> = (12..=32)
            .map(|tick| nav(tick, "Unknown { since: 0 }"))
            .collect();
        assert!(judge_nav_lines(&unsettled, 32).is_err());

        let mut gap: Vec<_> = (12..31)
            .map(|tick| nav(tick, "Unknown { since: 0 }"))
            .collect();
        gap.push(nav(32, "Clear"));
        assert!(judge_nav_lines(&gap, 32).is_err());
        assert!(judge_nav_lines(&[], 32).is_err());
    }

    #[test]
    fn unknown_settle_judge_waits_for_a_window_seen_from_its_first_frame() {
        let partial = window(500, 33)[5..].to_vec();
        assert_eq!(judge_unknown_settle(&partial), Ok(None));
        assert_eq!(judge_unknown_settle(&window(500, 20)), Ok(None));
    }
}
