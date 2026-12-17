use super::super::leg_types::{
    install_throwaway_home, legs, live, live_profile, post_relog_login, LegRun, Live, Phase,
    LEG_TIMEOUT,
};
use crate::{ProfileOptions, SharedClientTemplate, WalkArm};
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::GameSnapshot;
use nav_planner::pack::BankAccess;
use nav_planner::world::NavWorld;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vault::{Profile, ProfileSettings};

#[cfg_attr(test, test)]
#[cfg_attr(test, ignore = "requires LIVE=1 and the tunnelled local 289 engine")]
pub fn live_bankbudget_fetch_from_the_street() {
    assert!(
        live(),
        "live_bankbudget_fetch_from_the_street requires LIVE=1"
    );
    let scratch = install_throwaway_home();
    let options = live_profile(&scratch.path);
    let (full, booths) = load_street_worlds(&options);
    let profile = options
        .resolve_preset(None)
        .expect("live profile resolve")
        .bind()
        .expect("live profile bind");
    let template =
        SharedClientTemplate::load(Arc::clone(&profile)).expect("live template/world load");
    let name = fetch_account_name();
    let profiles = fetch_profiles(&name);
    let account_name = name.clone();
    let live_state = fresh_live_state(full, booths, name);
    let hook_state = Arc::clone(&live_state);
    let play = crate::run_with_template(
        template,
        true,
        profiles,
        |_| (None, None),
        move |c, _, _| super::drive(c, &hook_state),
    )
    .expect("live play starts");
    let deadline = Instant::now() + LEG_TIMEOUT * legs().len() as u32 + Duration::from_secs(120);
    await_fetch_verdict(&play, &live_state, &account_name, deadline);
}

/// Loads the baked 289 pack twice: the full stand table, and a booth-only table
/// the proof walks against.
fn load_street_worlds(options: &ProfileOptions) -> (Arc<NavWorld>, Arc<NavWorld>) {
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
    host_log!(
        stderr;
        Category::BankOp,
        Level::Info,
        "live_bank_fetch: port={:?} http={:?} cache={:?} stands={} booths={}",
        options.port,
        options.http_port,
        options.cache_dir,
        full.banks().len(),
        booths.banks().len()
    );
    (full, booths)
}

fn fetch_account_name() -> String {
    format!(
        "f{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
            % 1_000_000_000
    )
}

fn fetch_profiles(name: &str) -> Vec<Profile> {
    vec![Profile {
        username: name.to_owned(),
        password: name.to_owned().into(),
        uid: 274_279_003,
        settings: ProfileSettings::default(),
    }]
}

fn fresh_live_state(full: Arc<NavWorld>, booths: Arc<NavWorld>, name: String) -> Arc<Mutex<Live>> {
    Arc::new(Mutex::new(Live {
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
    }))
}

/// Polls the proof until it passes or fails, posting the relog login once the
/// account is waiting for it.
fn await_fetch_verdict(
    play: &crate::Play,
    live_state: &Mutex<Live>,
    account_name: &str,
    deadline: Instant,
) {
    let mut relog_posted = false;
    loop {
        let phase = live_state.lock().phase.clone();
        if matches!(phase, Phase::WaitRelog) && !relog_posted {
            relog_posted = true;
            post_relog_login(play, account_name);
        }
        match phase {
            Phase::Pass => {
                let s = play.statuses();
                assert!(
                    s.iter().any(|row| row.ingame && row.scene_state == 2),
                    "live bank fetch without ingame scene 2"
                );
                for line in &live_state.lock().passed {
                    host_log!(
                        stderr;
                        Category::BankOp,
                        Level::Info,
                        "live_bank_fetch: {line}"
                    );
                }
                host_log!(
                    stderr;
                    Category::BankOp,
                    Level::Info,
                    "PASS: live_bankbudget_fetch_from_the_street"
                );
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
