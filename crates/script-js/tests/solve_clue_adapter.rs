//! Public-path proof for the marshal-only SolveClue adapter. The catalog
//! embeds construct it in `onStart` and let `TaskBot.loop` drive
//! `validate` / `execute` on every tick, so these tests drive that same
//! shape — the clue task beside a sibling grind task, over a real
//! selected-revision isolate and the real posted snapshot pages. The adapter
//! owns no sequencing, so every assertion is about what the isolate machine
//! answered and what reached the interact drain.
use client::io::ClientRevision;
use script::interact::InteractReq;
use script::native::snapshot_source::{ItemRowInput, SceneEntityInput, SnapshotInput, TileInput};
use script_js::{LoadIsolate, LoadShape};
use std::time::{Duration, Instant};

#[path = "common/local_api_asset.rs"]
mod local_api_asset;
#[path = "common/local_game_data.rs"]
mod local_game_data;

/// `trail_clue_easy_simple001`: a selected search membership whose
/// `trail_coord` decodes to `(3209, 3218, 1)`.
const SEARCH_ID: i32 = 2677;

const DEATH_CHAT: [script::native::snapshot_source::ChatLineInput<'static>; 1] =
    [script::native::snapshot_source::ChatLineInput {
        seq: 1,
        text: "Oh dear, you are dead!",
        type_: 0,
        username: None,
    }];
/// The packed `access: "constrained"` row whose special runtime crosses the
/// Duel Arena before digging.
const CONSTRAINED_ID: i32 = 3554;
/// The special row's selected `trail_casket`.
const CASKET_ID: i32 = 3555;
/// `trail_clue_medium_sextant001`: the unguarded-dig membership whose
/// `trail_coord` decodes to `(3160, 3251, 0)`.
const UNGUARDED_ID: i32 = 2801;
/// The item the frozen `Spade` display belongs to: the pack row the Dig
/// resolves by posted name.
const SPADE_ITEM: i32 = 952;
/// The three selected coordinate-tool items the acquire chain joins by id, and
/// the display names their posted pack rows carry. A scene that posts no trio
/// is a scene the acquire chain owns rather than the dig arm the test drives.
const SEXTANT_ITEM: i32 = 2574;
const WATCH_ITEM: i32 = 2575;
const CHART_ITEM: i32 = 2576;
const TRIO_NAMES: [(i32, &str); 3] = [
    (SEXTANT_ITEM, "Sextant"),
    (WATCH_ITEM, "Watch"),
    (CHART_ITEM, "Chart"),
];
/// The decoded tile `SEARCH_ID` walks to.
const SEARCH_X: i32 = 3209;
const SEARCH_Z: i32 = 3218;
const SEARCH_LEVEL: i32 = 1;

/// `trail_clue_hard_riddle027`: the selected Entrana-box membership, whose
/// `trail_coord=0_44_52_2_23` decodes to `(2818, 3351, 0)` inside the cap box.
const ENTRANA_ID: i32 = 3579;
const ENTRANA_X: i32 = 2818;
const ENTRANA_Z: i32 = 3351;
/// Two worn names the monk's category rule restricts (`armour_helmet` and
/// `weapon_stab`): both are unequipped, listed, deposited and restored in
/// posted order.
const HELM_ITEM: i32 = 1163;
const DDS_ITEM: i32 = 1231;
/// A worn name the category rule lets through (uncategorised jewellery): never a verb and stays off the restore list.
const GLORY_ITEM: i32 = 1704;

/// The posted pages these tests need: the pack page is the `page` argument,
/// plus this call's `here` tile, its posted loc page, its posted stat page,
/// the posted display names the pack rows carry, the posted main modal and the
/// posted `hold || ours` pair.
struct Scene<'a> {
    here: Option<TileInput>,
    locs: &'a [SceneEntityInput<'a>],
    /// The display names the posted pack rows carry, by item id: the Drop, the
    /// Dig and the Open all resolve identity by posted name.
    names: &'a [(i32, &'a str)],
    /// The posted stat page can require waiting, but does not prove death.
    stats: &'a [script::native::snapshot_source::StatInput<'a>],
    /// Rust-decoded game chat supplies the shared native death latch.
    chat_lines: &'a [script::native::snapshot_source::ChatLineInput<'a>],
    main_modal_id: i32,
    hold: bool,
    ours: bool,
    /// The local account name read by the profile-global duel partner fence.
    my_name: Option<&'a str>,
    /// The posted npc page the talk arm reads.
    npcs: &'a [SceneEntityInput<'a>],
    /// The posted chat modal: `-1` is the closed one the page posts itself.
    chat_modal_id: i32,
    /// The posted `chat_continue`.
    chat_continue: bool,
    /// The posted count dialog the challenge step's answer rides.
    count_dialog_open: bool,
    /// The posted chat choices the trio acquire chain reads, in posted order:
    /// each row's own 1-based slot is its position here.
    options: &'a [script::native::snapshot_source::ChatOptionInput<'a>],
    /// Whether the posted pack carries the held coordinate trio: a dig-row
    /// scene needs it, because the acquire chain owns the row until it does.
    trio: bool,
    /// The posted worn page the Entrana strip reads: the raw
    /// `host().snapshot.equipment` rows with their own slot.
    equipment: &'a [ItemRowInput<'a>],
    /// The posted nearest Use-quickly booth the strip's and the restore's bank
    /// trip opens.
    nearest_booth: Option<&'a script::native::snapshot_source::NearestBoothInput<'a>>,
    /// The posted bank interface: the strip's deposit and the restore's claim
    /// go out only behind a posted open one.
    bank_open: bool,
}

impl Default for Scene<'_> {
    fn default() -> Self {
        Self {
            here: None,
            locs: &[],
            names: &[],
            stats: &[],
            chat_lines: &[],
            main_modal_id: 0,
            hold: false,
            ours: false,
            my_name: None,
            npcs: &[],
            chat_modal_id: -1,
            chat_continue: false,
            count_dialog_open: false,
            options: &[],
            trio: false,
            equipment: &[],
            nearest_booth: None,
            bank_open: false,
        }
    }
}

/// One posted worn row: the posted display name the unequip and reclaim read, the packed id that selects its category, and the slot the raw page carries.
fn worn_row(id: i32, name: &str, slot: i32) -> ItemRowInput<'_> {
    ItemRowInput {
        name: Some(name),
        count: 1,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot,
    }
}

/// The posted nearest Use-quickly booth the Entrana bank trip opens: the tile
/// beside the player, the loc's own id and the two labels the landed bank
/// helpers queue on `open-booth`.
const POSTED_BOOTH: script::native::snapshot_source::NearestBoothInput<'static> =
    script::native::snapshot_source::NearestBoothInput {
        x: 2810,
        z: 3350,
        level: 0,
        id: 2213,
        name: "Bank booth",
        op: "Use-quickly",
    };

fn post_page(iso: &LoadIsolate, tick: u64, page: &[(i32, i32)]) {
    post_scene(iso, tick, page, &Scene::default());
}

fn post_scene(iso: &LoadIsolate, tick: u64, page: &[(i32, i32)], scene: &Scene<'_>) {
    let mut held: Vec<(i32, i32)> = page.to_vec();
    if scene.trio {
        held.extend(TRIO_NAMES.iter().map(|(id, _)| (*id, 1)));
    }
    let rows: Vec<ItemRowInput<'_>> = held
        .iter()
        .enumerate()
        .map(|(slot, (id, count))| ItemRowInput {
            name: scene
                .names
                .iter()
                .find(|(item, _)| item == id)
                .map(|(_, name)| *name)
                .or_else(|| {
                    TRIO_NAMES
                        .iter()
                        .find(|(item, _)| item == id)
                        .map(|(_, name)| *name)
                }),
            count: *count,
            id: *id,
            ops: &[],
            noted: false,
            cert: -1,
            component_id: -1,
            slot: slot as i32,
        })
        .collect();
    let input = SnapshotInput {
        tick,
        here: scene.here,
        ingame: true,
        inv: &rows,
        inv_size: 28,
        stats: scene.stats,
        booths: &[],
        nearest_booth: scene.nearest_booth.map(|booth| {
            script::native::snapshot_source::NearestBoothInput {
                x: booth.x,
                z: booth.z,
                level: booth.level,
                id: booth.id,
                name: booth.name,
                op: booth.op,
            }
        }),
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: scene.bank_open,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: scene.count_dialog_open,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: scene.hold,
        ours: scene.ours,
        npcs: scene.npcs,
        locs: scene.locs,
        players: &[],
        ground: &[],
        equipment: scene.equipment,
        chat_open: false,
        chat_continue: scene.chat_continue,
        chat_text: None,
        chat_options: scene.options,
        side_tab: -1,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: scene.my_name,
        in_combat: false,
        animating: false,
        main_modal_id: scene.main_modal_id,
        chat_modal_id: scene.chat_modal_id,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: scene.chat_lines,
        bank_note_on: -1,
        bank_note_off: -1,
        scene_state: 0,
        weight: 0,
        combat_level: 0,
        camera_yaw: 0,
        camera_pitch: 0,
        teleports_enabled: false,
        self_slot: 0,
        trade_offer_open: false,
        trade_confirm_open: false,
        trade_partner: None,
        trade_mine: &[],
        trade_theirs: &[],
        trade_side: &[],
        trade_accept_id: -1,
        trade_decline_id: -1,
        shop_open: false,
        shop_stock: &[],
        reach: script::native::snapshot_source::ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    };
    iso.post_snapshot(script_js::wire::encode_snapshot(&input));
}

/// One posted loc row: the fields the frozen picker reads.
fn scene_loc<'a>(
    id: i32,
    x: i32,
    z: i32,
    level: i32,
    actions: &'a [String],
) -> SceneEntityInput<'a> {
    SceneEntityInput {
        index: 7,
        id,
        name: None,
        x,
        z,
        level,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: x,
        nz: z,
        shape: 0,
        angle: 0,
    }
}

fn spawn(src: &str) -> LoadIsolate {
    let data = api::game_data::for_revision(ClientRevision::R274)
        .expect("load revision 274 clue-adapter test data");
    let iso =
        LoadIsolate::spawn_with_game_data(src.to_string(), LoadShape::CompatClass, vec![], data)
            .expect("spawn solve-clue compatibility isolate");
    // `spawn` returns before V8 setup; the queued snapshot/tick/probe would
    // otherwise share one 10 s probe budget with setup itself. Under parallel
    // heavy validation setup alone can exceed it, so `tick(1)`'s probe times
    // out with empty logs ("isolate stopped after tick 1: []"). Wait for the
    // actual Ready transition here, still bounded, so each tick's own probe
    // only covers its tick.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match iso.poll_ready() {
            script_js::Ready::Ready => return iso,
            script_js::Ready::Failed(error) => panic!("isolate setup failed: {error}"),
            script_js::Ready::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            script_js::Ready::Pending => panic!("isolate setup timed out"),
        }
    }
}

/// The walked step the search membership's decoded tile is: the select
/// defaults are the ones an absent option takes on the isolate wire.
fn walk_to(x: i32, z: i32, level: i32) -> InteractReq {
    InteractReq::WalkNear {
        x,
        z,
        level,
        radius: 1,
        compat_tile_intent: false,
        allow_teleports: false,
        allow_wilderness: false,
        allow_bank_fetch: false,
        request_id: 0,
        track_door_crossing: false,
        avoid: Vec::new(),
        cross: Vec::new(),
        allow_prereq_dialogue: None,
        allow_quest_start: None,
    }
}

fn json(iso: &LoadIsolate, expr: &str) -> serde_json::Value {
    let raw = iso.probe(expr).expect("read solve-clue JSON probe result");
    serde_json::from_str(raw.as_str().expect("probe JSON string"))
        .expect("parse solve-clue probe JSON")
}

/// The probe's own scalar text: a `String(...)` expression reads back as the
/// string it produced, anything else as its JSON text.
fn probe_text(iso: &LoadIsolate, expr: &str) -> String {
    match iso.probe(expr).expect("read solve-clue text probe result") {
        serde_json::Value::String(text) => text,
        value => value.to_string(),
    }
}

/// A tick's barrier: `on_game_tick` is fire-and-forget, so a probe proves the
/// tick's JS ran and its interact batch was forwarded.
fn tick(iso: &LoadIsolate, n: u64) {
    iso.on_game_tick(n);
    if iso.probe("true").is_err() {
        panic!("isolate stopped after tick {n}: {:?}", iso.drain_logs());
    }
}

/// The isolate machine's own answer to a `next` on the token the task is
/// driving, called straight through the registered helper: the machine decides
/// whether that token is live, so the adapter cannot fake it. A task that
/// never began holds no token, and the machine answers the refusal.
fn machine_next(iso: &LoadIsolate, hold: bool) -> serde_json::Value {
    json(
        iso,
        &format!(
            "JSON.stringify(globalThis.rustyscript.functions.__rs2b0t_clue({{\
             op: 'next', token: globalThis.__rs_bot.solveClue.token, generation: 0, \
             hold: {hold}, held: [[{SEARCH_ID}, 1]] }}))"
        ),
    )
}

fn assert_clean(logs: &[String]) {
    assert!(logs.is_empty(), "the adapter must not throw: {logs:?}");
}

/// The idle ABI: construct, read status, own nothing, latch nothing. The
/// disabled gate is the whole session check, so no callback and no verb may
/// ride along even with a scroll held.
#[test]
fn solve_clue_adapter_surface_is_idle_and_owns_no_equipment() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import * as clueModule from '../../api/ai/clues/SolveClue.js';
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__reached = [];
        this.solveClue = new SolveClue({
            enabled: () => false,
            log: (message) => { globalThis.__reached.push('log:' + message); },
            setStatus: (message) => { globalThis.__reached.push('setStatus:' + message); },
            isFood: (name) => { globalThis.__reached.push('isFood:' + name); return false; },
            foodName: () => { globalThis.__reached.push('foodName'); return 'Lobster'; },
            foodWithdraw: () => { globalThis.__reached.push('foodWithdraw'); return 0; },
            weaponName: () => { globalThis.__reached.push('weaponName'); return 'Rune scimitar'; },
        });
        this.add(this.solveClue);
        const thrown = (fn) => {
            try { fn(); return 'no throw'; } catch (e) { return String(e && (e.message || e)); }
        };
        globalThis.__probe = JSON.stringify({
            status: this.solveClue.clueStatus(),
            owns: typeof this.solveClue.ownsEquipment === 'function'
                ? this.solveClue.ownsEquipment()
                : 'missing',
            retry: typeof this.solveClue.retry,
            retried: this.solveClue.retry(),
            note: thrown(() => this.solveClue.noteDeath()),
            exports: Object.keys(clueModule).sort().join(','),
            reached: globalThis.__reached,
        });
    }
}
"#;
    let iso = spawn(src);
    post_page(&iso, 1, &[(SEARCH_ID, 1)]);
    tick(&iso, 1);
    let value = json(&iso, "globalThis.__probe");
    assert!(
        iso.drain_interacts().is_empty(),
        "a disabled adapter queues nothing"
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_eq!(value["status"], "idle", "{value:?}");
    assert_eq!(value["owns"], false, "{value:?}");
    assert_eq!(
        value["retry"], "function",
        "the landed `SolveClue.retry()` seat: {value:?}"
    );
    assert_eq!(
        value["retried"], true,
        "the machine's own latch clear answers on an idle isolate too: {value:?}"
    );
    assert_eq!(value["note"], "no throw", "{value:?}");
    assert_eq!(
        value["exports"], "SolveClue,heldClueLikeId,walkToBank",
        "the module surface is the class and the two helpers: {value:?}"
    );
    assert_eq!(
        value["reached"],
        serde_json::json!([]),
        "a disabled session dispatches no callback: {value:?}"
    );
    assert_clean(&logs);
}

/// Frozen JiveDragons' initial bank (`walkToBank(SITE.bank, log)`, frozen
/// `SolveClue.ts:96-105`): one resilient world walk to the bank stand at
/// radius 3, settled by posted arrival, with the trail's teleport policy:
/// allowed by default, off once the card's `ClueExecutor.setTeleports(false)`.
#[test]
fn walk_to_bank_is_one_trail_walk_to_the_stand() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    for (set_teleports, teleports) in [("", true), ("ClueExecutor.setTeleports(false);", false)] {
        let src = format!(
            r#"
import {{ walkToBank }} from '../../api/ai/clues/SolveClue.js';
import {{ ClueExecutor }} from '../../api/ai/clues/ClueExecutor.js';
export default class T extends LoopingBot {{
    async loop() {{
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = null;
        {set_teleports}
        globalThis.__ok = await walkToBank({{ x: 2946, z: 3368, level: 0 }}, () => {{}});
    }}
}}
"#
        );
        let iso = spawn(&src);
        let far = Scene {
            here: Some(TileInput {
                x: 2900,
                z: 3400,
                level: 0,
            }),
            ..Scene::default()
        };
        post_scene(&iso, 1, &[], &far);
        tick(&iso, 1);
        let requests = iso.drain_interacts();
        assert!(
            matches!(
                requests.as_slice(),
                [InteractReq::WalkNear {
                    request_id,
                    x: 2946,
                    z: 3368,
                    level: 0,
                    radius: 3,
                    allow_teleports,
                    allow_wilderness: true,
                    allow_bank_fetch: true,
                    ..
                }] if *request_id != 0 && *allow_teleports == teleports
            ),
            "teleports {teleports}: {requests:?}"
        );
        assert_eq!(iso.probe("__ok").unwrap(), serde_json::Value::Null);
        let near = Scene {
            here: Some(TileInput {
                x: 2944,
                z: 3370,
                level: 0,
            }),
            ..Scene::default()
        };
        post_scene(&iso, 2, &[], &near);
        tick(&iso, 2);
        assert_eq!(iso.probe("__ok").unwrap(), true, "arrival within 3 settles");
        assert!(iso.drain_interacts().is_empty());
        iso.join();
    }
}

/// Disabled is validate-false, not a begin: the held row stays unclaimed, the
/// machine is left idle (a `next` on the token it never issued is stale) and
/// the sibling grind task takes the tick. The same task then runs the moment
/// the embed's gate comes back.
#[test]
fn solve_clue_adapter_does_not_begin_or_steal_the_grind_while_disabled() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__statuses = [];
        globalThis.__logs = [];
        globalThis.__reached = [];
        this.solveClue = new SolveClue({
            enabled: () => globalThis.__enabled === true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
            isFood: (name) => { globalThis.__reached.push('isFood:' + name); return false; },
            foodName: () => { globalThis.__reached.push('foodName'); return 'Lobster'; },
            foodWithdraw: () => { globalThis.__reached.push('foodWithdraw'); return 0; },
            weaponName: () => { globalThis.__reached.push('weaponName'); return 'Rune scimitar'; },
        });
        this.add(this.solveClue, {
            validate: () => true,
            execute: async () => { globalThis.__grind = (globalThis.__grind || 0) + 1; },
        });
    }
}
"#;
    let iso = spawn(src);
    let page = [(SEARCH_ID, 1)];

    post_page(&iso, 1, &page);
    tick(&iso, 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "a disabled clue task queues nothing"
    );
    assert_eq!(
        machine_next(&iso, false)["kind"],
        "aborted",
        "a disabled validate must not begin: the machine has no live token"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__grind)"),
        "1",
        "the sibling grind task takes the tick the clue task refused"
    );

    iso.probe("globalThis.__enabled = true").unwrap();
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            here: Some(TileInput {
                x: 3200,
                z: 3218,
                level: 1,
            }),
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![walk_to(SEARCH_X, SEARCH_Z, SEARCH_LEVEL)],
        "enabled again, the same task marshals the machine's own walk"
    );
    let value = json(
        &iso,
        "JSON.stringify({ grind: globalThis.__grind, logs: globalThis.__logs, \
          statuses: globalThis.__statuses, reached: globalThis.__reached })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_eq!(value["grind"], 1, "{value:?}");
    assert_eq!(value["logs"].as_array().map(Vec::len), Some(1), "{value:?}");
    assert_eq!(
        value["statuses"].as_array().map(Vec::len),
        Some(1),
        "{value:?}"
    );
    assert!(
        !value.to_string().contains("clue solved"),
        "nothing here marks the clue finished: {value:?}"
    );
    assert_clean(&logs);
}

/// The drain the embeds depend on: `TaskBot.validate` begins once,
/// `execute` answers `callback.enabled` with the embed's own gate, the logged
/// progress and status lines reach the host callbacks, and the machine's walk
/// and loc steps reach the interact drain with the landed field names.
#[test]
fn solve_clue_adapter_drains_the_search_step_over_the_task_loop() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        globalThis.__statuses = [];
        globalThis.__reached = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
            isFood: (name) => { globalThis.__reached.push('isFood:' + name); return false; },
            foodName: () => { globalThis.__reached.push('foodName'); return 'Lobster'; },
            foodWithdraw: () => { globalThis.__reached.push('foodWithdraw'); return 0; },
            weaponName: () => { globalThis.__reached.push('weaponName'); return 'Rune scimitar'; },
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let page = [(SEARCH_ID, 1)];
    let actions = vec!["Search".to_string()];
    let locs = [scene_loc(25, 3210, 3217, 1, &actions)];

    // Tick 1: identified and reported. A page with no posted `here` is no
    // arrival claim, so no verb rides along.
    post_page(&iso, 1, &page);
    tick(&iso, 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "a missing `here` is a wait, not a walk"
    );

    // Tick 2: posted far from the decoded tile — the machine's own walk.
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            here: Some(TileInput {
                x: 3200,
                z: 3218,
                level: 1,
            }),
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![walk_to(SEARCH_X, SEARCH_Z, SEARCH_LEVEL)],
        "the walk is the decoded tile with default flags"
    );

    // Tick 3: arrived, with the posted row the picker takes.
    post_scene(
        &iso,
        3,
        &page,
        &Scene {
            here: Some(TileInput {
                x: SEARCH_X,
                z: SEARCH_Z,
                level: SEARCH_LEVEL,
            }),
            locs: &locs,
            ..Scene::default()
        },
    );
    tick(&iso, 3);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Loc {
            x: 3210,
            z: 3217,
            level: 1,
            action: "Search".to_string(),
            id: Some(25),
        }],
        "the pick keeps the posted tile and id"
    );
    let value = json(
        &iso,
        "JSON.stringify({ status: globalThis.__rs_bot.solveClue.clueStatus(), \
          logs: globalThis.__logs, statuses: globalThis.__statuses, \
          reached: globalThis.__reached })",
    );
    let logs = iso.drain_logs();
    iso.join();
    let text = value.to_string();
    assert!(
        text.contains("trail_clue_easy_simple001"),
        "the machine's own progress and status identity reach the host: {value:?}"
    );
    assert_eq!(
        value["statuses"].as_array().map(Vec::len),
        Some(1),
        "{value:?}"
    );
    assert_eq!(value["logs"].as_array().map(Vec::len), Some(1), "{value:?}");
    assert_eq!(
        value["status"], value["statuses"][0],
        "clueStatus is the dispatched status line: {value:?}"
    );
    assert!(
        !text.contains("clue solved"),
        "the adapter marks nothing finished: {value:?}"
    );
    assert_eq!(
        value["reached"],
        serde_json::json!([]),
        "the unposted callback holes are never reached: {value:?}"
    );
    assert_clean(&logs);
}

/// The live-token rules: a cooperative interrupt returns with the token live,
/// the next tick's `validate` reuses that token instead of beginning a second
/// session, and a disabled gate refuses without aborting the session it
/// already has.
#[test]
fn solve_clue_adapter_keeps_a_live_token_and_never_begins_twice() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__statuses = [];
        this.solveClue = new SolveClue({
            enabled: () => globalThis.__enabled !== false,
            log: () => {},
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue, {
            validate: () => true,
            execute: async () => { globalThis.__grind = (globalThis.__grind || 0) + 1; },
        });
    }
}
"#;
    let iso = spawn(src);
    let page = [(SEARCH_ID, 1)];
    let actions = vec!["Search".to_string()];
    let locs = [scene_loc(25, 3210, 3217, 1, &actions)];

    // Tick 1: the posted interrupt. The session lives, the task returns.
    post_scene(
        &iso,
        1,
        &page,
        &Scene {
            ours: true,
            ..Scene::default()
        },
    );
    tick(&iso, 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "a cooperative interrupt queues no verb"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.validate())"),
        "true",
        "a live token validates true"
    );
    assert_eq!(
        machine_next(&iso, true)["kind"],
        "yield",
        "the first begin's token is still the machine's live token"
    );

    // Tick 2: the gate is false while the interrupt is still posted. The task
    // holds a live token, so `validate` answers false and the sibling grind
    // task takes the tick — the session it already has is not aborted.
    iso.probe("globalThis.__enabled = false").unwrap();
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            ours: true,
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    let queued = iso.drain_interacts();
    assert!(
        queued.is_empty(),
        "a disabled tick queues nothing: {queued:?}"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.validate())"),
        "false",
        "the embed's own gate is the validate answer"
    );
    assert_eq!(
        machine_next(&iso, true)["kind"],
        "yield",
        "a disabled validate leaves the live token in place"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__grind)"),
        "1",
        "the sibling grind task takes the disabled tick"
    );

    // Tick 3: enabled again with the interrupt still posted. The same session
    // keeps the token, and still reports nothing.
    iso.probe("globalThis.__enabled = true").unwrap();
    post_scene(
        &iso,
        3,
        &page,
        &Scene {
            ours: true,
            ..Scene::default()
        },
    );
    tick(&iso, 3);
    assert!(
        iso.drain_interacts().is_empty(),
        "a cooperative interrupt queues no verb"
    );

    // Tick 4: the interrupt lifted, and `here` is posted far from the decoded
    // tile. The same session drains — a second begin would have killed its
    // token and re-run the gate callbacks.
    post_scene(
        &iso,
        4,
        &page,
        &Scene {
            here: Some(TileInput {
                x: 3200,
                z: 3218,
                level: 1,
            }),
            ..Scene::default()
        },
    );
    tick(&iso, 4);
    assert_eq!(
        iso.drain_interacts(),
        vec![walk_to(SEARCH_X, SEARCH_Z, SEARCH_LEVEL)],
        "the live session resumed on the same token"
    );
    assert_eq!(
        machine_next(&iso, true)["kind"],
        "yield",
        "validate never began again: the token is still live"
    );

    // Tick 5: arrived — the same session keeps draining.
    post_scene(
        &iso,
        5,
        &page,
        &Scene {
            here: Some(TileInput {
                x: SEARCH_X,
                z: SEARCH_Z,
                level: SEARCH_LEVEL,
            }),
            locs: &locs,
            ..Scene::default()
        },
    );
    tick(&iso, 5);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Loc {
            x: 3210,
            z: 3217,
            level: 1,
            action: "Search".to_string(),
            id: Some(25),
        }],
        "the resumed session keeps draining"
    );
    let value = json(
        &iso,
        "JSON.stringify({ statuses: globalThis.__statuses, grind: globalThis.__grind })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_eq!(
        value["statuses"].as_array().map(Vec::len),
        Some(1),
        "one session, one gate: a second begin would have reported again: {value:?}"
    );
    assert_eq!(value["grind"], 1, "{value:?}");
    assert!(
        !value.to_string().contains("clue solved"),
        "nothing here marks the clue finished: {value:?}"
    );
    assert_clean(&logs);
}

/// Losing the held row ends the session without a completion kind: the token
/// dies, the adapter queues nothing more, the frozen pack page lets the
/// sibling grind task back in, and the next held row begins a fresh session.
#[test]
fn solve_clue_adapter_finishes_none_held_without_a_solved_mark() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__statuses = [];
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue, {
            validate: () => true,
            execute: async () => { globalThis.__grind = (globalThis.__grind || 0) + 1; },
        });
    }
}
"#;
    let iso = spawn(src);
    let page = [(SEARCH_ID, 1)];

    // Tick 1: the session opens over the held row.
    post_page(&iso, 1, &page);
    tick(&iso, 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "no posted `here`, no verb"
    );

    // Tick 2: the row left the pack. The machine ends the session, and the
    // adapter stops on its own abort.
    post_page(&iso, 2, &[]);
    tick(&iso, 2);
    assert!(
        iso.drain_interacts().is_empty(),
        "a finished session queues nothing"
    );
    assert_eq!(
        machine_next(&iso, false)["kind"],
        "aborted",
        "the token is dead, and the end state is not a continue kind"
    );

    // Tick 3: nothing held. `validate` is false, so the grind task gets the
    // tick instead of a second session.
    post_page(&iso, 3, &[]);
    tick(&iso, 3);
    assert!(
        iso.drain_interacts().is_empty(),
        "nothing to do, nothing queued"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__grind)"),
        "1",
        "the finished clue task gives the tick back"
    );

    // Tick 4: a scroll is held again — a fresh session, never a resumed dead
    // one.
    post_page(&iso, 4, &page);
    tick(&iso, 4);
    let value = json(
        &iso,
        "JSON.stringify({ statuses: globalThis.__statuses, logs: globalThis.__logs, \
          grind: globalThis.__grind, status: globalThis.__rs_bot.solveClue.clueStatus() })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_eq!(
        value["statuses"].as_array().map(Vec::len),
        Some(2),
        "the held row begins a second session: {value:?}"
    );
    assert_eq!(value["grind"], 1, "{value:?}");
    let text = value.to_string();
    assert!(
        text.contains("trail_clue_easy_simple001"),
        "the second session reports the same identity: {value:?}"
    );
    assert!(
        !text.contains("clue solved"),
        "a finished session is never a solved mark: {value:?}"
    );
    assert_clean(&logs);
}

/// The held casket's own Open: the machine's `held` step reaches the drain as
/// a held-item interaction, and the duel-crossing clue beside it never steals
/// the casket's precedence.
#[test]
fn solve_clue_adapter_opens_the_held_casket_over_the_queue() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: () => {},
            setStatus: () => {},
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let pair = [(CONSTRAINED_ID, 1), (CASKET_ID, 1)];

    post_page(&iso, 1, &pair);
    tick(&iso, 1);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Casket".to_string(),
            action: "Open".to_string(),
            slot: None,
            target_item_id: None,
        }],
        "the casket Open is a held-item request"
    );

    // The casket gone: the 3554 crossing decides nothing until the scene
    // posts where the player stands, so nothing is queued.
    post_page(&iso, 2, &[(CONSTRAINED_ID, 1)]);
    tick(&iso, 2);
    assert!(
        iso.drain_interacts().is_empty(),
        "a crossing with no posted position queues no interaction"
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_clean(&logs);
}

#[test]
fn clue_3554_family_embeds_duel_travel_then_dig() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: () => {},
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    iso.post_settings_bag(
        serde_json::json!({ "clueDuelPartner": "Helper" })
            .as_object()
            .unwrap(),
    );
    let page = [(CONSTRAINED_ID, 1), (SPADE_ITEM, 1)];
    // In the target pen, short of the packed tile.
    let in_pen = Scene {
        here: Some(TileInput {
            x: 3380,
            z: 3250,
            level: 0,
        }),
        names: &[(SPADE_ITEM, "Spade")],
        my_name: Some("Solver"),
        trio: true,
        ..Scene::default()
    };

    post_scene(&iso, 1, &page, &in_pen);
    tick(&iso, 1);
    let requests = iso.drain_interacts();
    assert!(
        matches!(
            requests.as_slice(),
            [InteractReq::WalkNear {
                x: 3374,
                z: 3250,
                level: 0,
                radius: 1,
                request_id,
                ..
            }] if *request_id != 0
        ),
        "the family owns the crossing's resilient last leg before the clue verb: {requests:?}"
    );

    let at_tile = Scene {
        here: Some(TileInput {
            x: 3374,
            z: 3250,
            level: 0,
        }),
        ..in_pen
    };
    post_scene(&iso, 2, &page, &at_tile);
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Spade".into(),
            action: "Dig".into(),
            slot: None,
            target_item_id: None,
        }],
        "after travel settles the same clue token reaches its Dig"
    );
    let callback_logs = json(&iso, "JSON.stringify(globalThis.__logs)");
    assert!(
        callback_logs
            .to_string()
            .contains("trail_clue_hard_sextant028"),
        "{callback_logs}"
    );
    assert!(
        !callback_logs
            .to_string()
            .contains("set Global clue duel partner"),
        "{callback_logs}"
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_clean(&logs);
}

#[test]
fn clue_3554_family_logs_and_refuses_missing_or_self_partner() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: () => {},
        });
        this.add(this.solveClue);
    }
}
"#;
    for partner in [None, Some(" solver ")] {
        let iso = spawn(src);
        if let Some(partner) = partner {
            iso.post_settings_bag(
                serde_json::json!({ "clueDuelPartner": partner })
                    .as_object()
                    .unwrap(),
            );
        }
        let scene = Scene {
            here: Some(TileInput {
                x: 3368,
                z: 3274,
                level: 0,
            }),
            my_name: Some("Solver"),
            ..Scene::default()
        };
        post_scene(&iso, 1, &[(CONSTRAINED_ID, 1)], &scene);
        tick(&iso, 1);
        assert!(
            iso.drain_interacts().is_empty(),
            "invalid partner must not start travel"
        );
        let callback_logs = json(&iso, "JSON.stringify(globalThis.__logs)");
        assert!(
            callback_logs.to_string().contains(
                "set Global clue duel partner and run that account in Duel Arena Clue helper mode"
            ),
            "{callback_logs}"
        );
        let logs = iso.drain_logs();
        iso.join();
        assert_clean(&logs);
    }
}

/// Frozen `walkAcrossClueDuel` needs the partner only to enter a pen from
/// outside: an account already in the target pen walks the last leg and
/// digs with no partner set.
#[test]
fn clue_3554_resumes_inside_the_target_pen_without_a_partner() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: () => {},
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let page = [(CONSTRAINED_ID, 1), (SPADE_ITEM, 1)];
    let in_pen = Scene {
        here: Some(TileInput {
            x: 3380,
            z: 3250,
            level: 0,
        }),
        names: &[(SPADE_ITEM, "Spade")],
        my_name: Some("Solver"),
        trio: true,
        ..Scene::default()
    };
    post_scene(&iso, 1, &page, &in_pen);
    tick(&iso, 1);
    assert!(matches!(
        iso.drain_interacts().as_slice(),
        [InteractReq::WalkNear {
            x: 3374,
            z: 3250,
            ..
        }]
    ));
    let at_tile = Scene {
        here: Some(TileInput {
            x: 3374,
            z: 3250,
            level: 0,
        }),
        ..in_pen
    };
    post_scene(&iso, 2, &page, &at_tile);
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Spade".into(),
            action: "Dig".into(),
            slot: None,
            target_item_id: None,
        }]
    );
    let callback_logs = json(&iso, "JSON.stringify(globalThis.__logs)");
    assert!(
        !callback_logs
            .to_string()
            .contains("set Global clue duel partner"),
        "{callback_logs}"
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_clean(&logs);
}

/// Frozen `walkAcrossClueDuel` retries one wrong obstacle arena: each wrong
/// pen is forfeited and left before the next entry, and the second is left
/// too before the crossing fails and the clue token dies.
#[test]
fn clue_3554_family_leaves_each_wrong_arena_before_failing() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: () => {},
        });
        globalThis.__solver = this.solveClue;
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    iso.post_settings_bag(
        serde_json::json!({ "clueDuelPartner": "Helper" })
            .as_object()
            .unwrap(),
    );
    let page = [(CONSTRAINED_ID, 1)];
    let forfeit = ["Forfeit".to_string()];
    let exit = [scene_loc(3203, 3345, 3243, 0, &forfeit)];
    let yes = [
        script::native::snapshot_source::ChatOptionInput {
            text: "Yes",
            com_id: 4883,
        },
        script::native::snapshot_source::ChatOptionInput {
            text: "No",
            com_id: 4884,
        },
    ];
    let lobby = Scene {
        here: Some(TileInput {
            x: 3368,
            z: 3274,
            level: 0,
        }),
        my_name: Some("Solver"),
        ..Scene::default()
    };
    // Pen 0, not the packed clue's pen 3.
    let wrong_pen = Scene {
        here: Some(TileInput {
            x: 3340,
            z: 3250,
            level: 0,
        }),
        locs: &exit,
        ..lobby
    };
    let asked = Scene {
        options: &yes,
        ..wrong_pen
    };
    let forfeited = |requests: &[InteractReq]| {
        requests
            == [InteractReq::Loc {
                x: 3345,
                z: 3243,
                level: 0,
                action: "Forfeit".into(),
                id: Some(3203),
            }]
    };
    let mut tick_no = 0;
    let mut step = |scene: &Scene<'_>| {
        tick_no += 1;
        post_scene(&iso, tick_no, &page, scene);
        tick(&iso, tick_no);
        iso.drain_interacts()
    };
    for attempt in 1..=2 {
        step(&lobby);
        assert!(forfeited(&step(&wrong_pen)), "attempt {attempt} forfeits");
        assert_eq!(step(&asked), [InteractReq::Answer { option: 1 }]);
        assert_ne!(
            iso.probe("globalThis.__solver.token").unwrap(),
            serde_json::Value::Null,
            "attempt {attempt}: the token lives until the wrong pen is left"
        );
    }
    step(&lobby);
    assert_eq!(
        iso.probe("globalThis.__solver.token").unwrap(),
        serde_json::Value::Null,
        "the family propagates the failed crossing as a terminal clue-duel abort"
    );
    let callback_logs = json(&iso, "JSON.stringify(globalThis.__logs)").to_string();
    assert_eq!(
        callback_logs
            .matches("assigned a different obstacle arena, retrying")
            .count(),
        2,
        "{callback_logs}"
    );
    assert_eq!(
        callback_logs.matches("forfeiting the clue duel").count(),
        2,
        "{callback_logs}"
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_clean(&logs);
}

/// The finished collect over the `TaskBot` loop: the machine's own exact
/// `'clue solved'` status reaches the embed's `setStatus`, the `grind-ready`
/// handback and the `done` that follows keep the loop running with no verb,
/// the token dies with the end, and the sibling grind task takes the next
/// tick. The mark is the isolate machine's — this adapter never invents it.
#[test]
fn solve_clue_adapter_finishes_the_collect_with_the_solved_mark() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__statuses = [];
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue, {
            validate: () => true,
            execute: async () => { globalThis.__grind = (globalThis.__grind || 0) + 1; },
        });
    }
}
"#;
    let iso = spawn(src);
    let casket = [(CASKET_ID, 1)];
    let quiet = Scene {
        main_modal_id: -1,
        ..Scene::default()
    };

    // Tick 1: the begin, the gate, the landed report and the casket's own
    // Open. The Open is the one step that yields, so it is the tick's verb.
    post_page(&iso, 1, &casket);
    tick(&iso, 1);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Casket".to_string(),
            action: "Open".to_string(),
            slot: None,
            target_item_id: None,
        }],
        "the casket Open is the landed held step"
    );

    // Tick 2: the casket left the pack. The reward interface is not posted, so
    // this call has nothing to close and nothing to take.
    post_scene(&iso, 2, &[], &quiet);
    tick(&iso, 2);
    assert!(
        iso.drain_interacts().is_empty(),
        "an empty reward page takes nothing"
    );

    // The frozen reward window is live time: past it the collect is over, and
    // the completion is the machine's own three steps — none of them a verb.
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    post_scene(&iso, 3, &[], &quiet);
    tick(&iso, 3);
    assert!(
        iso.drain_interacts().is_empty(),
        "the completion queues no verb"
    );

    // Tick 4: nothing is held, so the finished clue task gives the tick back.
    post_scene(&iso, 4, &[], &quiet);
    tick(&iso, 4);

    let value = json(
        &iso,
        "JSON.stringify({ statuses: globalThis.__statuses, logs: globalThis.__logs, \
          grind: globalThis.__grind, token: globalThis.__rs_bot.solveClue.token, \
          status: globalThis.__rs_bot.solveClue.clueStatus() })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_eq!(
        value["statuses"],
        serde_json::json!(["clue: trail_clue_hard_sextant028_casket", "clue solved"]),
        "the progress line and then the machine's own solved mark: {value:?}"
    );
    assert_eq!(
        value["status"], "clue solved",
        "the adapter remembers the machine's message, it does not invent it: {value:?}"
    );
    assert_eq!(
        value["token"],
        serde_json::Value::Null,
        "the `done` kills the token: {value:?}"
    );
    assert_eq!(
        value["grind"], 1,
        "the finished session hands the tick back: {value:?}"
    );
    assert!(
        !value.to_string().contains("ownsEquipment"),
        "the strip flag stays false and unpromoted: {value:?}"
    );
    assert_clean(&logs);
}

/// The native death latch over the `TaskBot` loop: zero effective hitpoints
/// alone waits. A fresh Rust-decoded death chat line ends the session, clears
/// the token, queues no verb and marks nothing solved; the sibling grind task
/// takes the next tick.
#[test]
fn solve_clue_adapter_ends_the_session_on_an_observed_death() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__statuses = [];
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue, {
            validate: () => true,
            execute: async () => { globalThis.__grind = (globalThis.__grind || 0) + 1; },
        });
    }
}
"#;
    let iso = spawn(src);
    let page = [(SEARCH_ID, 1)];
    let stats = [script::native::snapshot_source::StatInput {
        index: 3,
        name: "hitpoints",
        xp: 0,
        base: 40,
        effective: 0,
    }];

    // Tick 1: the session opens and idles — no posted `here`, so no verb.
    post_page(&iso, 1, &page);
    tick(&iso, 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "no posted `here`, no verb"
    );
    assert_ne!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)"),
        "null",
        "the session is live before the death"
    );

    // Tick 2: zero hitpoints without new death chat cannot end the token.
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            stats: &stats,
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert!(
        iso.drain_interacts().is_empty(),
        "zero hitpoints wait without an interact"
    );
    assert_eq!(machine_next(&iso, false)["kind"], "wait");
    assert_ne!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)"),
        "null",
        "zero hitpoints alone leave the session live"
    );

    // Tick 3: fresh native death chat is authoritative even after HP recovers.
    let recovered = [script::native::snapshot_source::StatInput {
        index: 3,
        name: "hitpoints",
        xp: 0,
        base: 40,
        effective: 40,
    }];
    post_scene(
        &iso,
        3,
        &page,
        &Scene {
            stats: &recovered,
            chat_lines: &DEATH_CHAT,
            ..Scene::default()
        },
    );
    tick(&iso, 3);
    assert!(
        iso.drain_interacts().is_empty(),
        "a death pushes no interact"
    );
    assert_eq!(
        machine_next(&iso, false)["kind"],
        "aborted",
        "the token is dead, and the end state is not a continue kind"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)"),
        "null",
        "the adapter cleared the dead token"
    );

    // Tick 4: the row is gone, so the finished session gives the tick back and
    // marks nothing solved.
    post_page(&iso, 4, &[]);
    tick(&iso, 4);
    let value = json(
        &iso,
        "JSON.stringify({ statuses: globalThis.__statuses, grind: globalThis.__grind })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_eq!(value["grind"], 1, "{value:?}");
    assert!(
        !value.to_string().contains("clue solved"),
        "a death is never a solved mark: {value:?}"
    );
    assert_clean(&logs);
}

/// The arrived dig with no Spade over the `TaskBot` loop: the machine's named
/// `supplies-needed` wait-class keeps the token live, the adapter delays a
/// tick exactly like `wait`, fetches nothing and gives the grind task no tick.
/// The same live token Digs once the pack posts the item.
#[test]
fn solve_clue_adapter_keeps_the_token_live_over_a_missing_spade() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__statuses = [];
        globalThis.__logs = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue, {
            validate: () => true,
            execute: async () => { globalThis.__grind = (globalThis.__grind || 0) + 1; },
        });
    }
}
"#;
    let iso = spawn(src);
    let page = [(UNGUARDED_ID, 1)];
    let with_spade = [(UNGUARDED_ID, 1), (SPADE_ITEM, 1)];
    let names = [(SPADE_ITEM, "Spade")];
    let arrived = TileInput {
        x: 3160,
        z: 3251,
        level: 0,
    };

    // Tick 1: arrived on the decoded tile with no Spade posted. The machine's
    // wait-class reaches the adapter, which keeps the token and queues nothing.
    post_scene(
        &iso,
        1,
        &page,
        &Scene {
            here: Some(arrived),
            trio: true,
            ..Scene::default()
        },
    );
    tick(&iso, 1);
    assert!(iso.drain_interacts().is_empty(), "no Spade, no Dig");
    let token = probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)");
    assert_ne!(token, "null", "the wait-class is a live session");

    // Tick 2: the pack posts the Spade: the same token Digs.
    post_scene(
        &iso,
        2,
        &with_spade,
        &Scene {
            here: Some(arrived),
            names: &names,
            trio: true,
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Spade".to_string(),
            action: "Dig".to_string(),
            slot: None,
            target_item_id: None,
        }],
        "the posted Spade is the Dig"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)"),
        token,
        "the wait-class never re-began the session"
    );
    let value = json(
        &iso,
        "JSON.stringify({ statuses: globalThis.__statuses, grind: globalThis.__grind })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert!(
        value["grind"].is_null(),
        "a live wait-class never hands the tick to the grind: {value:?}"
    );
    assert!(
        !value.to_string().contains("clue solved"),
        "a missing Spade is never a solved mark: {value:?}"
    );
    assert_clean(&logs);
}
/// `trail_clue_easy_simple005`: the talk membership whose jm2 spawn is unique —
/// `hans` at `(3207, 3233, 0)`.
const TALK_ID: i32 = 2681;
const TALK_X: i32 = 3207;
const TALK_Z: i32 = 3233;
/// `trail_clue_medium_anagram001`: the challenge parent `Hazelmere`, whose
/// `2842` scroll answers `"6859"`.
const TALK_CHALLENGE_ID: i32 = 2841;
const CHALLENGE_ID: i32 = 2842;
const CHALLENGE_ANSWER: i32 = 6859;

/// One posted npc row as SNAP posts it and the talk arm reads it.
fn scene_npc<'a>(
    index: i32,
    id: i32,
    name: &'a str,
    tile: TileInput,
    distance: i32,
    actions: &'a [String],
) -> SceneEntityInput<'a> {
    SceneEntityInput {
        index,
        id,
        name: Some(name),
        x: tile.x,
        z: tile.z,
        level: tile.level,
        distance,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: tile.x,
        nz: tile.z,
        shape: 0,
        angle: 0,
    }
}

/// The compat adapter's own talk drain: the machine's `walk` and `npc` kinds
/// reach the interact drain as `InteractReq::Walk` / `InteractReq::Npc`, an
/// open chat stops the Talk-to, and the empty page ends the session with no
/// solved mark and no second begin.
#[test]
fn solve_clue_adapter_drains_the_talk_step_over_the_task_loop() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        globalThis.__statuses = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let page = [(TALK_ID, 1)];
    let talk_to = vec!["Talk-to".to_string()];
    let on_tile = [scene_npc(
        3,
        0,
        "Hans",
        TileInput {
            x: TALK_X,
            z: TALK_Z,
            level: 0,
        },
        1,
        &talk_to,
    )];

    // Tick 1: identified and reported. A page with no posted `here` is no
    // arrival claim, so no verb rides along.
    post_page(&iso, 1, &page);
    tick(&iso, 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "a missing `here` is a wait, not a walk"
    );

    // Tick 2: posted far from the published tile — the machine's own walk.
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            here: Some(TileInput {
                x: 3100,
                z: 3233,
                level: 0,
            }),
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![walk_to(TALK_X, TALK_Z, 0)],
        "the walk is the published x/z/plane"
    );

    // Tick 3: arrived with the step's own npc posted: the Talk-to.
    post_scene(
        &iso,
        3,
        &page,
        &Scene {
            here: Some(TileInput {
                x: TALK_X,
                z: TALK_Z,
                level: 0,
            }),
            npcs: &on_tile,
            ..Scene::default()
        },
    );
    tick(&iso, 3);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Npc {
            name: "Hans".to_string(),
            action: "Talk-to".to_string(),
            index: Some(3),
        }],
        "the Talk-to keeps the posted identity and index"
    );

    // Tick 4: the same scene behind an open chat: no second Talk-to.
    post_scene(
        &iso,
        4,
        &page,
        &Scene {
            here: Some(TileInput {
                x: TALK_X,
                z: TALK_Z,
                level: 0,
            }),
            npcs: &on_tile,
            chat_modal_id: 968,
            ..Scene::default()
        },
    );
    tick(&iso, 4);
    assert!(
        iso.drain_interacts().is_empty(),
        "an open chat blocks the Talk-to"
    );

    // Tick 5: a posted `chat_continue` (no options, no count dialog) is
    // drained first, as frozen `drainChat`: a continue, never the Talk-to.
    post_scene(
        &iso,
        5,
        &page,
        &Scene {
            here: Some(TileInput {
                x: TALK_X,
                z: TALK_Z,
                level: 0,
            }),
            npcs: &on_tile,
            chat_continue: true,
            ..Scene::default()
        },
    );
    tick(&iso, 5);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::ContinueDialog { component_id: None }],
        "a posted continue is continued before the Talk-to"
    );

    // Tick 6: fresh native death chat ends the session: the token is gone
    // and nothing was solved.
    let dead = [script::native::snapshot_source::StatInput {
        index: 3,
        name: "hitpoints",
        xp: 0,
        base: 40,
        effective: 0,
    }];
    post_scene(
        &iso,
        6,
        &page,
        &Scene {
            here: Some(TileInput {
                x: TALK_X,
                z: TALK_Z,
                level: 0,
            }),
            npcs: &on_tile,
            stats: &dead,
            chat_lines: &DEATH_CHAT,
            ..Scene::default()
        },
    );
    tick(&iso, 6);
    assert!(
        iso.drain_interacts().is_empty(),
        "a death pushes no interact"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)"),
        "null",
        "the dead token is released, not reused"
    );

    // Tick 7: the empty page is the landed C3 refusal: the session still has
    // no token, and nothing was solved.
    post_page(&iso, 7, &[]);
    tick(&iso, 7);
    assert!(
        iso.drain_interacts().is_empty(),
        "a refused begin has no verbs"
    );
    let value = json(
        &iso,
        "JSON.stringify({ token: String(globalThis.__rs_bot.solveClue.token), \
          status: globalThis.__rs_bot.solveClue.clueStatus(), \
          logs: globalThis.__logs, statuses: globalThis.__statuses })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert!(
        !value.to_string().contains("clue solved"),
        "no talk step is ever a solved mark: {value:?}"
    );
    assert_eq!(
        value["token"], "null",
        "the refused begin leaves no live token: {value:?}"
    );
    assert_clean(&logs);
}

/// The trio acquire chain over the compat adapter's own drain: the machine's
/// `walk`, `npc`, `answer` and `continue` steps reach the interact drain as
/// `InteractReq::Walk` / `Npc` / `Answer` / `ContinueDialog` — this adapter's
/// own arms, never the loc fall-through — and once the pack holds the trio the
/// same token falls through to the landed Dig.
#[test]
fn solve_clue_adapter_drains_the_trio_acquire_over_the_task_loop() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        globalThis.__statuses = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let data = api::game_data::for_revision(ClientRevision::R274).unwrap();
    let giver = data
        .trio_givers()
        .expect("trio_givers")
        .rows
        .iter()
        .find(|row| row.alias == "observatory_professor")
        .expect("the professor row")
        .clone();
    let spawn = giver.spawn.as_ref().expect("published spawn");
    let page = [(UNGUARDED_ID, 1)];
    let with_spade = [(UNGUARDED_ID, 1), (SPADE_ITEM, 1)];
    let names = [(SPADE_ITEM, "Spade")];
    let far = TileInput {
        x: 3100,
        z: 3300,
        level: 0,
    };
    let arrived = TileInput {
        x: 3160,
        z: 3251,
        level: 0,
    };
    let professor = TileInput {
        x: spawn.x,
        z: spawn.z,
        level: spawn.plane,
    };
    let talk_to = vec!["Talk-to".to_string()];
    let posted = [scene_npc(
        9,
        giver.id,
        giver.name.as_str(),
        professor,
        1,
        &talk_to,
    )];

    // Tick 1: no posted `here` at all, and no trio held: no arrival claim and
    // no blind walk.
    post_page(&iso, 1, &page);
    tick(&iso, 1);
    assert!(iso.drain_interacts().is_empty(), "no `here` is a wait");

    // Tick 2: still no trio: the chain's own walk is the giver's published
    // tile, never the row's decoded one.
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            here: Some(far),
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![walk_to(spawn.x, spawn.z, spawn.plane)],
        "the acquire chain walks to the published tile"
    );

    // Tick 3: arrived with the giver posted: the Talk-to.
    post_scene(
        &iso,
        3,
        &page,
        &Scene {
            here: Some(professor),
            npcs: &posted,
            ..Scene::default()
        },
    );
    tick(&iso, 3);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Npc {
            name: giver.name.clone(),
            action: "Talk-to".to_string(),
            index: Some(9),
        }],
        "the Talk-to is the posted identity and index"
    );

    // Tick 4: the closed handler's option, posted second: that posted 1-based
    // slot is the answer, through the clue adapter's own arm.
    let options = [
        script::native::snapshot_source::ChatOptionInput {
            text: "Who are you?",
            com_id: 4883,
        },
        script::native::snapshot_source::ChatOptionInput {
            text: "Talk about Treasure Trails.",
            com_id: 4884,
        },
    ];
    post_scene(
        &iso,
        4,
        &page,
        &Scene {
            here: Some(professor),
            npcs: &posted,
            chat_modal_id: 968,
            options: &options,
            ..Scene::default()
        },
    );
    tick(&iso, 4);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Answer { option: 2 }],
        "the one selected literal is the answer, and it is never a loc"
    );

    // Tick 5: the linear half: the posted `chat_continue`.
    post_scene(
        &iso,
        5,
        &page,
        &Scene {
            here: Some(professor),
            npcs: &posted,
            chat_modal_id: 968,
            chat_continue: true,
            ..Scene::default()
        },
    );
    tick(&iso, 5);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::ContinueDialog { component_id: None }],
        "the posted continue is the landed continue step"
    );

    // Tick 6: the posted pack holds the trio: the same token falls through to
    // the landed Dig on the row's own decoded tile.
    post_scene(
        &iso,
        6,
        &with_spade,
        &Scene {
            here: Some(arrived),
            names: &names,
            trio: true,
            ..Scene::default()
        },
    );
    tick(&iso, 6);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Spade".to_string(),
            action: "Dig".to_string(),
            slot: None,
            target_item_id: None,
        }],
        "the held trio is the fall-through to the Dig"
    );

    let value = json(
        &iso,
        "JSON.stringify({ token: String(globalThis.__rs_bot.solveClue.token), \
          logs: globalThis.__logs, statuses: globalThis.__statuses })",
    );
    let logs = iso.drain_logs();
    iso.join();
    assert_ne!(
        value["token"], "null",
        "the chain never re-began: {value:?}"
    );
    let text = value.to_string();
    for forbidden in ["clue solved", "supplies-needed", "guardian-lost", "abandon"] {
        assert!(!text.contains(forbidden), "{forbidden} {value:?}");
    }
    assert_clean(&logs);
}

/// The compat adapter's challenge path: a page that holds only the selected
/// `2842` scroll opens a session on its parent talk step, and the posted count
/// dialog reaches the drain as `InteractReq::AnswerCount` — the clue adapter's
/// own arm, never the loc fall-through.
#[test]
fn solve_clue_adapter_answers_the_count_dialog_over_the_task_loop() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        globalThis.__statuses = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let page = [(CHALLENGE_ID, 1)];
    let talk_to = vec!["Talk-to".to_string()];

    // Tick 1: the scroll alone, behind the posted count dialog. The seam joins
    // the parent, and the answer is the selected string.
    post_scene(
        &iso,
        1,
        &page,
        &Scene {
            here: Some(TileInput {
                x: 2678,
                z: 3086,
                level: 1,
            }),
            count_dialog_open: true,
            ..Scene::default()
        },
    );
    tick(&iso, 1);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::AnswerCount {
            value: CHALLENGE_ANSWER,
        }],
        "the count dialog takes the selected answer"
    );

    // Tick 2: the dialog is closed and the parent's npc is posted on the
    // published plane-1 tile: the parent's own Talk-to.
    let hazelmere = [scene_npc(
        7,
        669,
        "Hazelmere",
        TileInput {
            x: 2678,
            z: 3086,
            level: 1,
        },
        1,
        &talk_to,
    )];
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            here: Some(TileInput {
                x: 2678,
                z: 3086,
                level: 1,
            }),
            npcs: &hazelmere,
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Npc {
            name: "Hazelmere".to_string(),
            action: "Talk-to".to_string(),
            index: Some(7),
        }],
        "the parent's own Talk-to follows the answer"
    );

    let value = json(
        &iso,
        "JSON.stringify({ token: String(globalThis.__rs_bot.solveClue.token), \
          logs: globalThis.__logs, statuses: globalThis.__statuses })",
    );
    let logs = iso.drain_logs();
    iso.join();
    let text = value.to_string();
    assert!(
        text.contains("trail_clue_medium_anagram001"),
        "the step is the parent's: {value:?}"
    );
    assert!(
        text.contains(&TALK_CHALLENGE_ID.to_string()),
        "the parent id is the step: {value:?}"
    );
    assert!(
        !text.contains("2842"),
        "the scroll id is never the step: {value:?}"
    );
    assert!(!text.contains("clue solved"), "{value:?}");
    assert_clean(&logs);
}

/// The public Entrana path banks and restores every worn restricted category.
/// The monk's rule has no dagger-ID exception: weapon_stab and armour_helmet
/// are forbidden, while jewellery remains worn (content scripts/areas/
/// area_port_sarim/scripts/monk_of_entrana.rs2:26-50). Ownership survives
/// retry/abandon and clears only after both original items are worn again.
#[test]
fn solve_clue_adapter_strips_and_restores_entrana_gear_before_the_solved_mark() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        globalThis.__statuses = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let page = [(ENTRANA_ID, 1)];
    let booth_tile = TileInput {
        x: 2810,
        z: 3350,
        level: 0,
    };

    // Tick 1: the first restricted worn item is unequipped and remembered.
    let dagger_first = [
        worn_row(DDS_ITEM, "Dragon dagger(p)", 3),
        worn_row(HELM_ITEM, "Rune full helm", 0),
        worn_row(GLORY_ITEM, "Amulet of glory", 2),
    ];
    post_scene(
        &iso,
        1,
        &page,
        &Scene {
            equipment: &dagger_first,
            ..Scene::default()
        },
    );
    tick(&iso, 1);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Unequip {
            name: "Dragon dagger(p)".to_string(),
        }],
        "the first category-restricted name is the landed unequip — the worn row's own Remove"
    );
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.ownsEquipment())"
        ),
        "true",
        "the content rule has no dagger-ID exclusion from restoration"
    );

    // Tick 2: the dagger unequipped for real — it left the worn page and it is
    // in the pack — so the helm is next, and the adapter's own read follows the
    // machine's list. `retry()` in the middle of the strip is the latch clear
    // and nothing else.
    let helm_left = [
        worn_row(HELM_ITEM, "Rune full helm", 0),
        worn_row(GLORY_ITEM, "Amulet of glory", 2),
    ];
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            equipment: &helm_left,
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Unequip {
            name: "Rune full helm".to_string(),
        }],
        "the next category-restricted name is unequipped"
    );
    let probe = json(
        &iso,
        "JSON.stringify({ owns: globalThis.__rs_bot.solveClue.ownsEquipment(), \
          retried: globalThis.__rs_bot.solveClue.retry(), \
          after: globalThis.__rs_bot.solveClue.ownsEquipment(), \
          token: String(globalThis.__rs_bot.solveClue.token), \
          validate: globalThis.__rs_bot.solveClue.validate() })",
    );
    assert_eq!(probe["owns"], true, "{probe:?}");
    assert_eq!(probe["retried"], true, "{probe:?}");
    assert_eq!(
        probe["after"], true,
        "retry never touches the list: {probe:?}"
    );
    assert_ne!(probe["token"], "null", "retry never aborts: {probe:?}");
    assert_eq!(probe["validate"], true, "{probe:?}");

    // Tick 3: both restricted worn items are now held and remembered.
    // The permitted amulet stays worn; the bank pass follows posted order.
    let held = [(ENTRANA_ID, 1), (DDS_ITEM, 1), (HELM_ITEM, 1)];
    let names = [
        (DDS_ITEM, "Dragon dagger(p)"),
        (HELM_ITEM, "Rune full helm"),
    ];
    let amulet_only = [worn_row(GLORY_ITEM, "Amulet of glory", 2)];
    post_scene(
        &iso,
        3,
        &held,
        &Scene {
            equipment: &amulet_only,
            names: &names,
            here: Some(booth_tile),
            nearest_booth: Some(&POSTED_BOOTH),
            ..Scene::default()
        },
    );
    tick(&iso, 3);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::WalkNearestBank],
        "the deposit's own stand walk, picked in Rust"
    );

    // Tick 4: beside the posted booth — its own identity, and never a copied
    // tile.
    post_scene(
        &iso,
        4,
        &held,
        &Scene {
            equipment: &amulet_only,
            names: &names,
            here: Some(booth_tile),
            nearest_booth: Some(&POSTED_BOOTH),
            ..Scene::default()
        },
    );
    tick(&iso, 4);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::OpenBooth {
            x: 2810,
            z: 3350,
            level: 0,
            id: 2213,
            name: Some("Bank booth".to_string()),
            action: Some("Use-quickly".to_string()),
        }],
        "the posted booth's own open, no invented stand"
    );

    // Tick 5: the bank is open; the first restricted category is deposited.
    post_scene(
        &iso,
        5,
        &held,
        &Scene {
            equipment: &amulet_only,
            names: &names,
            here: Some(booth_tile),
            nearest_booth: Some(&POSTED_BOOTH),
            bank_open: true,
            ..Scene::default()
        },
    );
    tick(&iso, 5);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Deposit {
            name: "Dragon dagger(p)".to_string(),
            id: None,
        }],
        "the category-restricted dagger is deposited"
    );

    // Tick 6: it landed — the listed helm's own deposit follows.
    let helm_only = [(ENTRANA_ID, 1), (HELM_ITEM, 1)];
    post_scene(
        &iso,
        6,
        &helm_only,
        &Scene {
            equipment: &amulet_only,
            names: &names,
            here: Some(booth_tile),
            nearest_booth: Some(&POSTED_BOOTH),
            bank_open: true,
            ..Scene::default()
        },
    );
    tick(&iso, 6);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Deposit {
            name: "Rune full helm".to_string(),
            id: None,
        }],
        "the category-restricted helm and nothing else is deposited"
    );

    // Tick 7: it landed — the interface closes.
    post_scene(
        &iso,
        7,
        &page,
        &Scene {
            equipment: &amulet_only,
            here: Some(booth_tile),
            nearest_booth: Some(&POSTED_BOOTH),
            bank_open: true,
            ..Scene::default()
        },
    );
    tick(&iso, 7);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Close],
        "the strip's own close before the row's arms run"
    );

    // Tick 8: the strip is settled and the row's own search arm runs: the walk
    // to its selected decode, with the name still listed for the restore.
    post_scene(
        &iso,
        8,
        &page,
        &Scene {
            equipment: &amulet_only,
            here: Some(booth_tile),
            nearest_booth: Some(&POSTED_BOOTH),
            ..Scene::default()
        },
    );
    tick(&iso, 8);
    assert_eq!(
        iso.drain_interacts(),
        vec![walk_to(ENTRANA_X, ENTRANA_Z, 0)],
        "the box row's own walk follows the settled strip"
    );
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.ownsEquipment())"
        ),
        "true",
        "the listed name outlives the strip step"
    );

    // Tick 9: the machine's own abandon terminal — no production trigger, so
    // the machine's own seat is the only way to write the latch — and the tick
    // that lets the adapter see the dead token.
    let left = json(
        &iso,
        "JSON.stringify(globalThis.rustyscript.functions.__rs2b0t_clue({ op: 'abandon' }))",
    );
    assert_eq!(left["kind"], "abandon", "{left:?}");
    post_scene(
        &iso,
        9,
        &page,
        &Scene {
            equipment: &amulet_only,
            ..Scene::default()
        },
    );
    tick(&iso, 9);
    assert!(
        iso.drain_interacts().is_empty(),
        "the terminal queues nothing"
    );
    assert_eq!(
        probe_text(&iso, "String(globalThis.__rs_bot.solveClue.token)"),
        "null",
        "the abandon terminal kills the token the adapter held"
    );
    // The same row, still held: the adapter's own gate is false and its own
    // begin is refused — no token is handed out for the latched row.
    post_scene(
        &iso,
        10,
        &page,
        &Scene {
            equipment: &amulet_only,
            ..Scene::default()
        },
    );
    tick(&iso, 10);
    assert!(
        iso.drain_interacts().is_empty(),
        "a refused begin queues no verb"
    );
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.validate()) + \
             '/' + String(globalThis.__rs_bot.solveClue.token)"
        ),
        "false/null",
        "the adapter's own gate is refused while the latch holds the row"
    );
    // `retry()` — the adapter's own seat — clears it, and the same row begins
    // again with a live token the adapter holds.
    let cleared = json(
        &iso,
        "JSON.stringify({ retried: globalThis.__rs_bot.solveClue.retry(), \
          validate: globalThis.__rs_bot.solveClue.validate(), \
          token: String(globalThis.__rs_bot.solveClue.token) })",
    );
    assert_eq!(cleared["retried"], true, "{cleared:?}");
    assert_eq!(cleared["validate"], true, "{cleared:?}");
    assert_ne!(cleared["token"], "null", "{cleared:?}");
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.ownsEquipment())"
        ),
        "true",
        "the latch clear is not the list's: {cleared:?}"
    );

    // Tick 11: the casket is held instead, so the trail reaches its collect.
    // The casket is never a strip row.
    let casket = [(CASKET_ID, 1)];
    post_page(&iso, 11, &casket);
    tick(&iso, 11);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Held {
            name: "Casket".to_string(),
            action: "Open".to_string(),
            slot: None,
            target_item_id: None,
        }],
        "the held casket's own Open"
    );

    // Tick 12: the casket left. The reward window is real time, so the collect
    // waits it out before its exit.
    let quiet = Scene {
        equipment: &amulet_only,
        main_modal_id: -1,
        ..Scene::default()
    };
    post_scene(&iso, 12, &[], &quiet);
    tick(&iso, 12);
    assert!(
        iso.drain_interacts().is_empty(),
        "an empty reward page takes nothing"
    );
    std::thread::sleep(std::time::Duration::from_millis(2_100));

    // Tick 13: both original items are available to reclaim. The dagger was
    // stripped first, so it must be restored before the helm and solved mark.
    let back = [(DDS_ITEM, 1), (HELM_ITEM, 1)];
    let back_names = names;
    post_scene(
        &iso,
        13,
        &back,
        &Scene {
            names: &back_names,
            equipment: &amulet_only,
            main_modal_id: -1,
            ..Scene::default()
        },
    );
    tick(&iso, 13);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Wear {
            name: "Dragon dagger(p)".to_string(),
            id: None,
            slot: None,
        }],
        "the collect's exit wears the listed name back on"
    );
    assert_eq!(
        probe_text(
            &iso,
            "String((globalThis.__statuses || []).indexOf('clue solved') === -1)"
        ),
        "true",
        "no solved mark rides the reclaim"
    );
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.ownsEquipment())"
        ),
        "true",
        "the name is listed until it is worn again"
    );

    // Tick 14: the dagger is worn; the helm must still be restored.
    post_scene(
        &iso,
        14,
        &[(HELM_ITEM, 1)],
        &Scene {
            names: &back_names,
            equipment: &[worn_row(DDS_ITEM, "Dragon dagger(p)", 3)],
            main_modal_id: -1,
            ..Scene::default()
        },
    );
    tick(&iso, 14);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Wear {
            name: "Rune full helm".to_string(),
            id: None,
            slot: None,
        }]
    );
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.ownsEquipment())"
        ),
        "true"
    );

    // Tick 15: both originals are worn. Only now can completion clear ownership.
    post_scene(
        &iso,
        15,
        &[],
        &Scene {
            equipment: &[
                worn_row(DDS_ITEM, "Dragon dagger(p)", 3),
                worn_row(HELM_ITEM, "Rune full helm", 0),
            ],
            main_modal_id: -1,
            ..Scene::default()
        },
    );
    tick(&iso, 15);
    assert!(
        iso.drain_interacts().is_empty(),
        "the completion queues no verb"
    );
    let value = json(
        &iso,
        "JSON.stringify({ statuses: globalThis.__statuses, logs: globalThis.__logs, \
          token: String(globalThis.__rs_bot.solveClue.token), \
          owns: globalThis.__rs_bot.solveClue.ownsEquipment(), \
          status: globalThis.__rs_bot.solveClue.clueStatus() })",
    );
    let logs = iso.drain_logs();
    iso.join();
    let statuses = value["statuses"]
        .as_array()
        .expect("status lines")
        .iter()
        .filter_map(|line| line.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        statuses.last().copied(),
        Some("clue solved"),
        "the machine's own mark is the last status: {value:?}"
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|line| line.contains("clue solved"))
            .count(),
        1,
        "exactly one solved mark, and only after the reclaim: {value:?}"
    );
    assert!(
        statuses
            .iter()
            .any(|line| line.contains("trail_clue_hard_riddle027")),
        "the stripped row's own identity was reported: {value:?}"
    );
    assert_eq!(value["status"], "clue solved", "{value:?}");
    assert_eq!(
        value["token"], "null",
        "the done kills the token: {value:?}"
    );
    assert_eq!(
        value["owns"], false,
        "the machine's list is empty and the adapter reads it: {value:?}"
    );
    let text = value.to_string();
    for forbidden in [
        "restore-incomplete",
        "bank-approach-failed",
        "supplies-needed",
    ] {
        assert!(
            !text.contains(forbidden),
            "the happy path logs no failure: {forbidden} {value:?}"
        );
    }
    assert_clean(&logs);
}

/// A connection boundary keeps the session's own strip list. The isolate's
/// `reset_session_work` is the host's relog path: it drops the live step and
/// its token and nothing else, so the reclaim the strip already owes survives
/// it. `ownsEquipment()` is the frozen `strippedGear` read, so it still answers
/// true after the boundary — and the fresh session the adapter begins on the
/// next tick still carries that reclaim instead of grinding without armour.
/// Only a fresh task instance (operator Stop/Start) starts the list over.
#[test]
fn solve_clue_adapter_keeps_the_stripped_list_across_a_connection_boundary() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let src = r#"
import { SolveClue } from '../../api/ai/clues/SolveClue.js';
export default class T extends TaskBot {
    onStart() {
        globalThis.__logs = [];
        globalThis.__statuses = [];
        this.solveClue = new SolveClue({
            enabled: () => true,
            log: (message) => { globalThis.__logs.push(String(message)); },
            setStatus: (message) => { globalThis.__statuses.push(String(message)); },
        });
        this.add(this.solveClue);
    }
}
"#;
    let iso = spawn(src);
    let page = [(ENTRANA_ID, 1)];
    let amulet_only = [worn_row(GLORY_ITEM, "Amulet of glory", 2)];

    // Tick 1: the strip's own unequip lists the helm.
    post_scene(
        &iso,
        1,
        &page,
        &Scene {
            equipment: &[worn_row(HELM_ITEM, "Rune full helm", 0)],
            ..Scene::default()
        },
    );
    tick(&iso, 1);
    assert_eq!(
        iso.drain_interacts(),
        vec![InteractReq::Unequip {
            name: "Rune full helm".to_string(),
        }],
        "the strip takes the restricted name off"
    );
    assert_eq!(
        probe_text(
            &iso,
            "String(globalThis.__rs_bot.solveClue.ownsEquipment())"
        ),
        "true",
        "the listed name is what the adapter reads"
    );

    // The connection boundary: the host's own relog path.
    iso.reset_session_work(None);

    // The page still holds the row, and the adapter's own read still answers
    // from the machine's list — the reclaim outlived the relog.
    post_scene(
        &iso,
        2,
        &page,
        &Scene {
            equipment: &amulet_only,
            ..Scene::default()
        },
    );
    tick(&iso, 2);
    let value = json(
        &iso,
        "JSON.stringify({ owns: globalThis.__rs_bot.solveClue.ownsEquipment(), \
          validate: globalThis.__rs_bot.solveClue.validate(), \
          token: String(globalThis.__rs_bot.solveClue.token) })",
    );
    assert_eq!(
        value["owns"], true,
        "a connection boundary is not a retry and not a stop: {value:?}"
    );
    assert_eq!(value["validate"], true, "{value:?}");
    assert_ne!(
        value["token"], "null",
        "the adapter's fresh session is live: {value:?}"
    );
    // The fresh session owns the reclaim: the strip's own passes run again over
    // the new page rather than the list having been forgotten.
    let interacted = iso.drain_interacts();
    let logs = iso.drain_logs();
    iso.join();
    assert!(
        interacted.is_empty() || matches!(interacted[0], InteractReq::WalkNear { .. }),
        "the row's own arm runs with the list still owed: {interacted:?}"
    );
    assert_clean(&logs);
}
