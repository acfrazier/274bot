use super::super::evidence_writer::{
    write_failure_sidecar, EvidenceJob, EvidenceRequest, EvidenceSidecar, EvidenceWriter, PngColor,
};
use super::super::{run_with_template, tele_args, ProfileOptions, SharedClientTemplate};
use super::leg_types::{install_throwaway_home, live, post_relog_login};
use super::teller_script::{count_item, tile_tuple, validate_teller_trace, TellerScript};
use super::teller_types::{
    TellerLive, TellerOutcome, TellerPrep, TellerTrace, LAW_RUNE_ID, MAGE_BANK_NAME, MAGE_CELLAR,
    MAGE_NPC_NAME,
};
use api::interact;
use api::snapshot::GameSnapshot;
use client::client::Client;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vault::{Profile, ProfileSettings};

type TellerProfile = (
    Arc<super::super::ServerProfile>,
    Arc<SharedClientTemplate>,
    Arc<api::game_data::SelectedGameData>,
    Arc<api::named_banks::NamedBankFacts>,
);

fn required_path(key: &str) -> Result<PathBuf, String> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .ok_or_else(|| format!("{key} must point at the local 289 fixture"))
}

/// The profile options of the local 289 teller proof, from the fixture's paths
/// and the configured ports.
fn teller_profile_options(
    scratch: &Path,
    nav_pack: PathBuf,
    engine_dir: PathBuf,
    catalog_root: PathBuf,
    port: u16,
    http_port: u16,
) -> ProfileOptions {
    ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(port),
        http_port: Some(http_port),
        nav_pack: Some(nav_pack),
        nav_flags: std::env::var_os("GATHERER_NAV_FLAGS").map(PathBuf::from),
        engine_dir: Some(engine_dir),
        #[cfg(feature = "test-support")]
        vault_path: Some(scratch.join("vault")),
        unpack_dir: Some(scratch.join("unpack")),
        catalog_root: Some(catalog_root),
        ..ProfileOptions::default()
    }
}

pub(super) fn live_teller_profile(scratch: &Path) -> Result<TellerProfile, String> {
    let (nav_pack, engine_dir, catalog_root) = fixture_paths()?;
    let options = teller_profile_options(
        scratch,
        nav_pack,
        engine_dir,
        catalog_root,
        super::leg_types::env_port("GATHERER_GAME_PORT", 45594),
        super::leg_types::env_port("GATHERER_HTTP_PORT", 2080),
    );
    let profile = options.resolve_preset(None)?.bind()?;
    if profile.profile_class() != super::super::ProfileClass::Local
        || profile.client().game_host() != "127.0.0.1"
    {
        return Err("native teller proof requires a loopback local engine".into());
    }
    let selected = profile
        .game_data()
        .ok_or("native teller proof needs selected 289 game data")?;
    let template = SharedClientTemplate::load(Arc::clone(&profile))?;
    let world = template
        .world()
        .ok_or("native teller proof needs the selected navigation world")?;
    if world.named_bank_facts().is_none() {
        world.bind_named_bank_facts(&selected)?;
    }
    let facts = Arc::clone(
        world
            .named_bank_facts()
            .ok_or("selected template has no bound named-bank facts")?,
    );
    mage_teller_metadata(&facts)?;
    Ok((profile, template, selected, facts))
}

/// The three absolute fixture paths the local 289 proof reads from the environment.
fn fixture_paths() -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let nav_pack = required_path("GATHERER_NAV_PACK")?;
    let engine_dir = required_path("GATHERER_ENGINE_DIR")?;
    let catalog_root = required_path("GATHERER_CATALOG_ROOT")?;
    for (name, path) in [
        ("GATHERER_NAV_PACK", &nav_pack),
        ("GATHERER_ENGINE_DIR", &engine_dir),
        ("GATHERER_CATALOG_ROOT", &catalog_root),
    ] {
        if !path.is_absolute() {
            return Err(format!("{name} must be absolute: {}", path.display()));
        }
    }
    Ok((nav_pack, engine_dir, catalog_root))
}

/// Checks that the selected Mage Arena bank carries the teller NPC metadata the native script needs.
fn mage_teller_metadata(facts: &api::named_banks::NamedBankFacts) -> Result<(), String> {
    let mage = facts
        .banks()
        .iter()
        .find(|bank| bank.name == MAGE_BANK_NAME)
        .ok_or("selected game data has no Mage Arena bank definition")?;
    let definition = mage
        .definition
        .ok_or("Mage Arena bank has no selected definition")?;
    let npc = definition
        .npc
        .ok_or("Mage Arena bank definition has no teller NPC")?;
    // Native dialogue comes from the packed access, not catalogue wording.
    if npc.name != MAGE_NPC_NAME || npc.op != "Talk-to" {
        return Err(format!(
            "unexpected Mage Arena teller metadata: npc={npc:?}"
        ));
    }
    Ok(())
}

fn teller_evidence_dir(account: &str) -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("LIVE_EVIDENCE_DIR")
            .expect("live_mage_teller_native_real_play_receipt requires LIVE_EVIDENCE_DIR"),
    );
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    root.join(format!("gatherer_mage_teller_{account}_utc-{epoch}Z"))
}

/// The slot-thread half of a teller capture: render (needs the client) into
/// native pixmap words. Encode and file writes happen on the shared
/// background evidence writer, so this hook keeps only the render hitch.
pub(crate) struct TellerFrame {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<i32>,
}

pub(crate) fn render_teller_frame(client: &mut Client) -> Result<TellerFrame, String> {
    let render_start = Instant::now();
    let mut renderer = client::render::Renderer::new_prefer(client.config.lowmem, false);
    let was_draw = client.draw;
    client.set_draw(true);
    let frame = renderer.mainredraw(client);
    client.set_draw(was_draw);
    let client::render::backend::FrameOutput::PixMap(pixels) = frame else {
        return Err("real Client render did not return a CPU PixMap".into());
    };
    let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "capture-render site=teller {}x{} render_ms={:.1}",
        pixels.width, pixels.height, render_ms,
    );
    Ok(TellerFrame {
        width: pixels.width as u32,
        height: pixels.height as u32,
        pixels: pixels.pixels,
    })
}

fn save_teller_evidence(
    client: &mut Client,
    directory: &Path,
    account: &str,
    trace: &TellerTrace,
    writer: &EvidenceWriter,
) -> Result<EvidenceJob, String> {
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("create {}: {error}", directory.display()))?;
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    let step = if matches!(trace.outcome, Some(TellerOutcome::Passed)) {
        "01-final"
    } else {
        "FAIL-final"
    };
    let png_path = directory.join(format!("{epoch}Z_{step}.png"));
    let json_path = directory.join(format!("{epoch}Z_{step}.json"));
    let outcome = match trace.outcome.as_ref() {
        Some(TellerOutcome::Passed) => "passed",
        Some(TellerOutcome::Failed(_)) => "failed",
        None => "incomplete",
    };
    let receipt = serde_json::json!({
        "scenario": "gatherer_mage_teller_native_real_play",
        "account": account,
        "origin": tile_tuple(MAGE_CELLAR),
        "seed": {
            "id": LAW_RUNE_ID,
            "count": 1,
            "classification": "unrelated consumable; not a gathered product",
        },
        "started_at": trace.started_at,
        "selection": {
            "bank": trace.selected_bank,
            "kind": trace.selected_kind,
            "access_kind": trace.access_kind,
            "npc": trace.access_npc,
            "choose": trace.access_choice,
            "operation": trace.access_operation,
            "op_code": trace.access_op_code,
            "access_tile": trace.access_tile,
        },
        "open_loaded": trace.open_loaded,
        "deposit": {
            "observed_count": trace.deposited,
            "inventory_law_runes_after": trace.inventory_law_after_deposit,
            "bank_law_runes_after": trace.bank_law_after_deposit,
            "bank_law_runes_before": trace.bank_law_before,
        },
        "withdraw": {
            "complete": trace.withdrew_complete,
            "inventory_law_runes_after": trace.inventory_law_after_withdraw,
            "bank_law_runes_after": trace.bank_law_after_withdraw,
        },
        "close": {
            "observed": trace.closed_observed,
            "bank_open_after": trace.final_bank_open,
        },
        "final": {
            "tile": trace.final_tile,
            "inventory_law_runes": trace.final_inventory_law,
            "live_tile": trace.live_tile,
            "live_bank_open": trace.live_bank_open,
            "live_inventory_law_runes": trace.live_inventory_law,
        },
        "outcome": outcome,
        "failure": trace.failure,
        "image": {
            "format": "PNG",
            "path": png_path,
            "renderer": "real Client CpuPix3D framebuffer",
            "error": serde_json::Value::Null,
        },
    });
    let sidecar = EvidenceSidecar {
        path: json_path,
        receipt,
        patch_error: Some(Box::new(|receipt, error| {
            receipt["image"]["error"] = serde_json::Value::String(error.to_owned());
        })),
    };
    match render_teller_frame(client) {
        Ok(frame) => Ok(writer.submit(EvidenceRequest {
            png_path,
            width: frame.width,
            height: frame.height,
            pixels: frame.pixels,
            color: PngColor::Rgba,
            sidecar: Some(sidecar),
        })),
        // Render needs the client, so its failure is reported inline; the
        // sidecar still lands with the error recorded, as before.
        Err(error) => Err(write_failure_sidecar(sidecar, &error)),
    }
}

fn teller_frame(client: &mut Client, shared: &Mutex<TellerLive>, account: &str) {
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(client);
    let now = Instant::now();
    let capture = {
        let mut live = shared.lock();
        if client.ingame && client.scene_state == 2 {
            live.trace.live_tile = snapshot.tile().map(|(x, z, level)| [x, z, level]);
            live.trace.live_bank_open = Some(snapshot.bank_component_id() >= 0);
            live.trace.live_inventory_law = Some(count_item(snapshot.inventory(), LAW_RUNE_ID));
        }
        if live.trace.outcome.is_none()
            && now.duration_since(live.started) > Duration::from_secs(180)
        {
            let message = format!(
                "Mage cellar setup timed out in {:?}; tile={:?}",
                live.phase,
                snapshot.tile()
            );
            live.fail(message);
        }
        advance_teller_prep(client, &mut live, &snapshot, now);
        fail_if_final_frame_open(&mut live, now);
        take_teller_capture(&mut live)
    };
    if let Some((directory, trace)) = capture {
        let writer = shared.lock().writer.clone();
        match save_teller_evidence(client, &directory, account, &trace, &writer) {
            Ok(job) => {
                shared.lock().capture_job = Some(job);
            }
            Err(error) => {
                let mut live = shared.lock();
                live.capture_written = true;
                live.capture_error = Some(error);
            }
        }
    }
    // The driver loop already polls `capture_written` under the cell
    // deadline; this marks it only once the background writer has the PNG
    // and sidecar durable, which is the bounded cell-end flush.
    poll_teller_capture(shared);
}

/// Advance the Mage cellar setup by one observed frame: the login, tutorial,
/// relog, teleport, bank close, inventory clear and law-rune seed.
fn advance_teller_prep(
    client: &mut Client,
    live: &mut TellerLive,
    snapshot: &GameSnapshot,
    now: Instant,
) {
    match live.phase {
        TellerPrep::WaitLogin | TellerPrep::SkipTutorial | TellerPrep::Logout => {
            advance_login(client, live, snapshot, now);
        }
        TellerPrep::WaitRelog | TellerPrep::Teleport => {
            advance_relog_teleport(client, live, snapshot, now);
        }
        TellerPrep::WaitCellar | TellerPrep::ClearInventory | TellerPrep::WaitClear => {
            advance_cellar(client, live, snapshot, now);
        }
        TellerPrep::SeedLawRune | TellerPrep::WaitSeed => {
            advance_law_seed(client, live, snapshot, now);
        }
        TellerPrep::Ready | TellerPrep::Failed => {}
    }
}

/// The login, tutorial skip and logout steps of the cellar setup.
fn advance_login(
    client: &mut Client,
    live: &mut TellerLive,
    snapshot: &GameSnapshot,
    now: Instant,
) {
    match live.phase {
        TellerPrep::WaitLogin => {
            if client.ingame && client.scene_state == 2 && snapshot.local_player().is_some() {
                live.phase = TellerPrep::SkipTutorial;
                live.last_action = now;
            }
        }
        TellerPrep::SkipTutorial
            if now.duration_since(live.last_action) >= Duration::from_millis(400) =>
        {
            let _ = interact::cheat(client, scenario::tutorial::TUTORIAL_SETVAR);
            live.last_action = now;
            live.phase = TellerPrep::Logout;
        }
        TellerPrep::Logout if now.duration_since(live.last_action) >= Duration::from_secs(2) => {
            let ifaces = Arc::clone(&client.ifaces);
            if interact::logout(client, &ifaces) {
                live.offline_seen = false;
                live.phase = TellerPrep::WaitRelog;
                live.last_action = now;
            } else {
                live.fail("tutorial relog logout interface was unavailable".into());
            }
        }
        _ => {}
    }
}

/// The relog and teleport steps of the cellar setup.
fn advance_relog_teleport(
    client: &mut Client,
    live: &mut TellerLive,
    snapshot: &GameSnapshot,
    now: Instant,
) {
    match live.phase {
        TellerPrep::WaitRelog => {
            if !client.ingame {
                live.offline_seen = true;
            } else if live.offline_seen
                && client.scene_state == 2
                && snapshot.local_player().is_some()
                && snapshot.inventory_size() > 0
            {
                live.phase = TellerPrep::Teleport;
                live.last_action = now;
            }
        }
        TellerPrep::Teleport
            if now.duration_since(live.last_action) >= Duration::from_millis(400) =>
        {
            let _ = interact::cheat(client, &tele_args(MAGE_CELLAR));
            live.last_action = now;
            live.phase = TellerPrep::WaitCellar;
        }
        _ => {}
    }
}

/// The bank-close, inventory-clear steps of the cellar setup.
fn advance_cellar(
    client: &mut Client,
    live: &mut TellerLive,
    snapshot: &GameSnapshot,
    now: Instant,
) {
    match live.phase {
        TellerPrep::WaitCellar => {
            if snapshot.tile() == Some((MAGE_CELLAR.x, MAGE_CELLAR.z, MAGE_CELLAR.level))
                && snapshot.bank_component_id() < 0
            {
                live.phase = TellerPrep::ClearInventory;
                live.last_action = now;
            } else if snapshot.bank_component_id() >= 0
                && now.duration_since(live.last_action) >= Duration::from_secs(2)
            {
                let _ = interact::Interactions::new(snapshot, client).close_modal();
                live.last_action = now;
            }
        }
        TellerPrep::ClearInventory
            if now.duration_since(live.last_action) >= Duration::from_millis(400) =>
        {
            let _ = interact::cheat(client, "~clearinv");
            live.last_action = now;
            live.phase = TellerPrep::WaitClear;
        }
        TellerPrep::WaitClear => {
            if snapshot.inventory().is_empty() {
                live.phase = TellerPrep::SeedLawRune;
                live.last_action = now;
            }
        }
        _ => {}
    }
}

/// The law-rune seed steps of the cellar setup.
fn advance_law_seed(
    client: &mut Client,
    live: &mut TellerLive,
    snapshot: &GameSnapshot,
    now: Instant,
) {
    match live.phase {
        TellerPrep::SeedLawRune
            if now.duration_since(live.last_action) >= Duration::from_millis(400) =>
        {
            let _ = interact::cheat(client, "give lawrune 1");
            live.last_action = now;
            live.phase = TellerPrep::WaitSeed;
        }
        TellerPrep::WaitSeed => {
            let law_runes = count_item(snapshot.inventory(), LAW_RUNE_ID);
            let only_law_runes = snapshot
                .inventory()
                .iter()
                .all(|item| item.def.id == LAW_RUNE_ID);
            if snapshot.tile() == Some((MAGE_CELLAR.x, MAGE_CELLAR.z, MAGE_CELLAR.level))
                && law_runes == 1
                && only_law_runes
                && snapshot.bank_component_id() < 0
            {
                live.phase = TellerPrep::Ready;
            }
        }
        _ => {}
    }
}

/// Fail the proof when a passed frame no longer shows the closed Mage bank at the
/// cellar with one law rune, eight seconds after the pass.
fn fail_if_final_frame_open(live: &mut TellerLive, now: Instant) {
    if matches!(live.trace.outcome.as_ref(), Some(TellerOutcome::Passed))
        && live
            .terminal_at
            .is_some_and(|at| now.duration_since(at) >= Duration::from_secs(8))
        && !(live.trace.live_tile == live.trace.final_tile
            && live.trace.live_bank_open == Some(false)
            && live.trace.live_inventory_law == Some(1))
    {
        let message = format!(
            "final live frame did not show closed Mage bank at the cellar with one law rune: {:?}",
            live.trace
        );
        live.fail(message);
    }
}

/// The capture to write once the frame is a pass or a failure, taken once.
fn take_teller_capture(live: &mut TellerLive) -> Option<(PathBuf, TellerTrace)> {
    let failure_ready = matches!(live.trace.outcome.as_ref(), Some(TellerOutcome::Failed(_)));
    let pass_ready = matches!(live.trace.outcome.as_ref(), Some(TellerOutcome::Passed))
        && live.trace.live_tile == live.trace.final_tile
        && live.trace.live_bank_open == Some(false)
        && live.trace.live_inventory_law == Some(1);
    if !live.capture_started && (failure_ready || pass_ready) {
        live.capture_started = true;
        Some((live.evidence_dir.clone(), live.trace.clone()))
    } else {
        None
    }
}

/// Mark the teller capture written once the background writer has it durable.
fn poll_teller_capture(shared: &Mutex<TellerLive>) {
    let completed = {
        let live = shared.lock();
        if live.capture_written {
            None
        } else {
            live.capture_job
                .clone()
                .and_then(|job| live.writer.poll(&job))
        }
    };
    if let Some(outcome) = completed {
        let mut live = shared.lock();
        live.capture_written = true;
        live.capture_error = outcome.into_error();
    }
}

#[cfg_attr(test, test)]
#[cfg_attr(
    test,
    ignore = "requires LIVE=1, GATHERER_NAV_PACK/GATHERER_ENGINE_DIR/GATHERER_CATALOG_ROOT and a local 289 engine"
)]
pub fn live_mage_teller_native_real_play_receipt() {
    assert!(
        live(),
        "live_mage_teller_native_real_play_receipt requires LIVE=1"
    );
    let home = install_throwaway_home();
    let (_profile, template, selected, facts) =
        live_teller_profile(&home.path).expect("load selected local 289 teller facts");
    let account = super::super::mint_live_names(1)
        .pop()
        .expect("mint one disposable Mage Arena teller account");
    let evidence_dir = teller_evidence_dir(&account);
    std::fs::create_dir_all(&evidence_dir).expect("create Mage Arena evidence directory");
    let (play, state) = start_teller_play(template, &account, &evidence_dir, &facts);
    run_teller_loop(&play, &account, &state, &facts, &selected, &evidence_dir);
}

/// Starts the real Play with the disposable teller account, wired to the shared
/// live state the frame hook writes into.
fn start_teller_play(
    template: Arc<SharedClientTemplate>,
    account: &str,
    evidence_dir: &Path,
    facts: &api::named_banks::NamedBankFacts,
) -> (crate::Play, Arc<Mutex<TellerLive>>) {
    let writer = Arc::new(EvidenceWriter::new(
        super::super::evidence_writer::DEFAULT_QUEUE_BOUND,
    ));
    let state = Arc::new(Mutex::new(TellerLive::new(
        evidence_dir.to_path_buf(),
        Arc::clone(&writer),
    )));
    let frame_state = Arc::clone(&state);
    let frame_account = account.to_owned();
    let play = run_with_template(
        template,
        true,
        vec![Profile {
            username: account.to_owned(),
            password: account.to_owned().into(),
            uid: 274_279_004,
            settings: ProfileSettings::default(),
        }],
        |_| (None, None),
        move |client, _, _| teller_frame(client, &frame_state, &frame_account),
    )
    .expect("start real Play for Mage Arena teller proof");
    assert_eq!(
        play.named_banks().banks(),
        facts.banks(),
        "Play and the native test script must use the same selected named-bank facts"
    );
    (play, state)
}

/// Polls the teller setup and starts the native script once it is ready, until
/// the verdict completes or a deadline fails the proof.
fn run_teller_loop(
    play: &crate::Play,
    account: &str,
    state: &Arc<Mutex<TellerLive>>,
    facts: &Arc<api::named_banks::NamedBankFacts>,
    selected: &Arc<api::game_data::SelectedGameData>,
    evidence_dir: &Path,
) {
    let deadline = Instant::now() + Duration::from_secs(210);
    let capture_deadline = deadline + Duration::from_secs(20);
    let mut script_started = false;
    let mut relog_posted = false;

    loop {
        let now = Instant::now();
        let ready = poll_teller_setup(play, account, state, deadline, now, &mut relog_posted);
        if ready && !script_started {
            script_started = true;
            start_teller_script(play, account, facts, selected, state);
        }
        if completed_teller_verdict(state, evidence_dir, script_started) {
            return;
        }
        if now >= capture_deadline {
            let live = state.lock();
            panic!(
                "FAIL: Mage Arena teller proof did not save final/failure evidence; phase={:?} trace={:#?}",
                live.phase, live.trace
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One poll of the Mage cellar setup: post the relog login once the setup reaches
/// its relog, and fail the proof at its deadline. Returns whether the setup is
/// ready for its native script.
fn poll_teller_setup(
    play: &crate::Play,
    account: &str,
    state: &Mutex<TellerLive>,
    deadline: Instant,
    now: Instant,
    relog_posted: &mut bool,
) -> bool {
    let mut live = state.lock();
    if live.phase == TellerPrep::WaitRelog && !*relog_posted {
        *relog_posted = true;
        post_relog_login(play, account);
    }
    if live.trace.outcome.is_none() && now >= deadline {
        let message = format!(
            "Mage cellar preparation/native action timed out in {:?}",
            live.phase
        );
        live.fail(message);
    }
    live.phase == TellerPrep::Ready
}

/// Start the native teller script on the real Play, once the setup is ready.
fn start_teller_script(
    play: &crate::Play,
    account: &str,
    facts: &Arc<api::named_banks::NamedBankFacts>,
    selected: &Arc<api::game_data::SelectedGameData>,
    state: &Arc<Mutex<TellerLive>>,
) {
    let start = play.script_start_handle();
    match start.start_test_script(
        account,
        Box::new(TellerScript::new(Arc::clone(facts), Arc::clone(state))),
        Some(Arc::clone(selected)),
    ) {
        Ok(run) => {
            if play.script_native_run(account) == Some(run) {
                play.wake(account);
            } else {
                state
                    .lock()
                    .fail("real Play did not publish the started native teller run".into());
            }
        }
        Err(error) => state.lock().fail(format!(
            "real Play rejected the native teller script: {error}"
        )),
    }
}

/// Judge the captured evidence once it is written: a pass returns `true`, a
/// failure or a missing terminal result panics, and no written capture returns
/// `false`.
fn completed_teller_verdict(
    state: &Mutex<TellerLive>,
    evidence_dir: &Path,
    script_started: bool,
) -> bool {
    let completed_capture = {
        let live = state.lock();
        live.capture_written
            .then(|| (live.trace.clone(), live.capture_error.clone()))
    };
    let Some((trace, capture_error)) = completed_capture else {
        return false;
    };
    if let Some(error) = capture_error {
        panic!("Mage Arena live evidence capture failed: {error}; trace={trace:#?}");
    }
    match trace.outcome.clone() {
        Some(TellerOutcome::Passed) => {
            validate_teller_trace(&trace)
                .unwrap_or_else(|error| panic!("Mage Arena receipt failed: {error}"));
            assert!(
                script_started,
                "native Teller receipt completed without starting its test Script"
            );
            println!(
                "PASS: live_mage_teller_native_real_play_receipt evidence={}",
                evidence_dir.display()
            );
            true
        }
        Some(TellerOutcome::Failed(message)) => {
            panic!(
                "FAIL: live_mage_teller_native_real_play_receipt: {message}; evidence={}",
                evidence_dir.display()
            );
        }
        None => panic!("FAIL: Mage Arena evidence was saved without a terminal result: {trace:#?}"),
    }
}
