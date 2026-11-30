// Task 10: Load isolate (out-of-tree only). `JsLibrary::load(path)` reads a
// JS file, classifies it, validates it compiles in a throwaway Runtime (the
// compile Runtime is dropped before `load()` returns), registers the card
// (same name overwrites; compiled picker names are reserved), and persists
// `{name, path}` to the store. `LoadIsolate::spawn` is the ONLY place a V8
// Runtime is created for a JS card — the panel calls it from Start, never
// from Load. API takes a filesystem path / String source; nothing here
// `include_str!`s a script tree.

#[path = "common/catalogue_state.rs"]
mod catalogue_state;

use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use api::interact::Driver;
use api::prot::Out;
use script::ctx::ScriptCtx;
use script::{CompiledId, ScriptSource, SlotScript};
use script_js::{JsLibrary, LoadIsolate, LoadShape};

#[path = "common/bank_slot.rs"]
mod bank_slot;
pub mod common;
#[path = "common/local_api_asset.rs"]
mod local_api_asset;
#[path = "common/local_game_data.rs"]
mod local_game_data;

/// Spawn and wait (bounded) for setup to finish. `spawn` returns before V8
/// setup, so tests that time JS against the wall clock start from Ready.
fn spawn_ready(js: String, shape: LoadShape, siblings: Vec<(String, String)>) -> LoadIsolate {
    let iso = LoadIsolate::spawn(js, shape, siblings).expect("spawn load-isolate test instance");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match iso.poll_ready() {
            script_js::Ready::Ready => return iso,
            script_js::Ready::Failed(e) => panic!("isolate setup failed: {e}"),
            script_js::Ready::Pending if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
            }
            script_js::Ready::Pending => panic!("isolate setup did not finish"),
        }
    }
}

fn wait_slot_state(slot: &mut SlotScript, want: script::RunState) {
    let timeout = if slot.state() == script::RunState::Starting {
        Duration::from_secs(10)
    } else {
        Duration::from_secs(5)
    };
    let deadline = Instant::now() + timeout;
    while slot.state() != want && Instant::now() < deadline {
        slot.observe_lifecycle();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(slot.state(), want, "last_error={:?}", slot.last_error());
}

// Manifest-bearing native fixture: each tick increments its own global.
const NATIVE_TICK: &str = "export const manifest = { apiVersion: 2, name: 'test', version: '1', author: 'test', description: 'test tick', category: 'Tests', tags: [], settings: {}, capabilities: [] };\n\
     export function tick(api) { globalThis.__rs_n = (globalThis.__rs_n || 0) + 1 }";

fn start_js_surface(
    slot: &mut SlotScript,
    source: impl Into<String>,
    shape: LoadShape,
) -> Result<(), script::slot::StartLoadError> {
    let source = source.into();
    let prepared = script_js::prepare_raw_origin_for_test("test.js", &source, &[])
        .expect("prepare test surface origin");
    assert_eq!(prepared.checked.shape(), shape, "test surface shape");
    slot.bind_surface_factory(Arc::new(script_js::surface::JsSurfaceFactory));
    slot.start_surface(script::surface::SurfaceStart {
        card: Arc::new(script_js::surface::JsStartCard {
            card_name: "test card".into(),
            source: Arc::<str>::from(prepared.js),
            checked: prepared.checked,
            siblings: Arc::<[(String, String)]>::from([]),
        }),
        settings_bag: None,
        game_data: None,
        named_banks: Arc::new(api::named_banks::NamedBankFacts::empty()),
        loadouts: Arc::<[api::loadout::Loadout]>::from([]),
        wilderness_rules: script::surface::no_wilderness(),
    })
}

// The brief's compat fixture: defineBot config with a `create()` bot.
const COMPAT_FIXTURE: &str =
    r#"export default defineBot({ name: "t", create() { return new (class { loop() {} }) } })"#;

// The catalog shape: a TS file with a typed default-export LoopingBot
// subclass. Transpiled at Load and at isolate spawn (types gone).
const CLASS_TS_FIXTURE: &str = r#"
export default class Burier extends LoopingBot {
    override loopDelay = 600;
    private n: number = 0;
    override loop() { this.n += 1; }
}
"#;

/// Accept-everything driver stub (same shape as the other script tests:
/// the crate's `test_support` module is unit-test-only, so integration
/// tests copy the stub).
#[derive(Default)]
struct NullDriver {
    out: OutSink,
}

impl Driver for NullDriver {
    fn set_menu(&mut self, _slot: i32, _action: i32, _a: i32, _b: i32, _c: i32) {}
    fn do_action(&mut self, _slot: i32) -> bool {
        true
    }
    fn dispatch_native_menu(
        &mut self,
        snapshot: &api::snapshot::GameSnapshot,
        target: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), api::interact::SendReason> {
        let (action, a, b, c) = match target {
            api::interact::NativeMenuTarget::NpcTalk(npc) => (
                client::client::MiniMenuAction::OP_NPC1,
                npc.index as i32,
                npc.network.x - snapshot.scene().base_x,
                npc.network.z - snapshot.scene().base_z,
            ),
            api::interact::NativeMenuTarget::Component { widget, action } => {
                (action, 0, 0, widget.component_id)
            }
        };
        self.set_menu(0, action, a, b, c);
        self.do_action(0)
            .then_some(())
            .ok_or(api::interact::SendReason::DriverRejected)
    }
    fn try_move(
        &mut self,
        _src_x: i32,
        _src_z: i32,
        _dx: i32,
        _dz: i32,
        _try_nearest: bool,
        _loc_width: i32,
        _loc_length: i32,
        _loc_angle: i32,
        _loc_shape: i32,
        _forceapproach: i32,
        _type: i32,
    ) -> bool {
        true
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        None
    }
    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }
    fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
        None
    }
    fn send_packet(&mut self, packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        packet.write_for_revision(self.revision(), &mut self.out)
    }
    fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
        true
    }
}

#[derive(Default)]
struct OutSink;

impl Out for OutSink {
    fn p1_enc(&mut self, _opcode: i32) {}
    fn p1(&mut self, _value: i32) {}
    fn p2(&mut self, _value: i32) {}
    fn p4(&mut self, _value: i32) {}
    fn pjstr(&mut self, _s: &str) {}
}

/// Unique temp dir per test binary (existing 274bot convention), plus a
/// per-test scratch subdir so parallel tests never share files.
fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("274bot-script-load-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create load-isolate test scratch directory");
    dir
}

fn scratch(name: &str) -> PathBuf {
    let dir = temp_dir().join(name);
    std::fs::create_dir_all(&dir).expect("create load-isolate fixture directory");
    dir
}

fn write_file(dir: &std::path::Path, name: &str, source: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, source).expect("write load-isolate fixture file");
    path
}

/// Hermetic library: in-memory references and a scratch-directory cache.
fn test_library(dir: &std::path::Path) -> JsLibrary {
    catalogue_state::library(dir.join("js-cache"))
}

// Task 9b: the snapshot posted into an isolate is a FlatBuffers blob, not
// a JSON string — a test posting JSON would smuggle the forbidden parse
// path back in. These helpers build the blob through the same encoder the
// host uses (`script_js::wire::encode_snapshot`).
fn post_snapshot_input(
    iso: &LoadIsolate,
    input: &script::native::snapshot_source::SnapshotInput<'_>,
) {
    iso.post_snapshot(script_js::wire::encode_snapshot(input));
}

fn client_adapter_facts<'a>(
    server_tile: Option<script::native::snapshot_source::TileInput>,
    bank_com_id: i32,
    chat_continue_component_id: i32,
    widget_facts: &'a [script::native::snapshot_source::WidgetFactInput<'a>],
) -> script::native::snapshot_source::ClientAdapterFactsInput<'a> {
    script::native::snapshot_source::ClientAdapterFactsInput {
        attached: true,
        map_build_base: (0, 0),
        server_tile,
        hint_tile_level: None,
        bank_com_id,
        chat_continue_component_id,
        chat_modal_texts: script::native::snapshot_source::MainModalTextsInput {
            root: -1,
            texts: &[],
        },
        widget_facts,
        player_count: 0,
        npc_count: 0,
        run_controls: None,
        login_message: "",
        menu_entries: &[],
        last_walk_path_local: &[],
        session_generation: 0,
        modal_close_generation: 0,
        projection_scene: None,
    }
}

fn post_snapshot_with_client_adapter(
    iso: &LoadIsolate,
    input: &script::native::snapshot_source::SnapshotInput<'_>,
    facts: script::native::snapshot_source::ClientAdapterFactsInput<'_>,
) {
    let native = script::native::snapshot_source::NativeFactsInput {
        client_adapter: Some(facts),
        ..Default::default()
    };
    iso.post_snapshot(script_js::wire::encode_snapshot_with_native(input, native));
}

/// Throw-shaped isolate lines: tick errors, not-v1, Error. Ordinary
/// `this.log` (BoneBurier status) is allowed.
fn is_throw_shaped_log(line: &str) -> bool {
    line.contains("not impl")
        || line.contains("Error")
        || line.contains("interrupted slow tick")
        || (line.starts_with("tick ") && line.contains(':'))
}

fn nc<'a>(name: Option<&'a str>, count: i32) -> script::native::snapshot_source::ItemRowInput<'a> {
    script::native::snapshot_source::ItemRowInput::nc(name, count)
}

fn item_row<'a>(
    id: i32,
    name: Option<&'a str>,
    count: i32,
    ops: &'a [String],
    noted: bool,
    cert: i32,
    component_id: i32,
) -> script::native::snapshot_source::ItemRowInput<'a> {
    script::native::snapshot_source::ItemRowInput {
        name,
        count,
        id,
        ops,
        noted,
        cert,
        component_id,
        slot: -1,
    }
}

/// The bank-side backpack's root and deposit grid in these fixtures.
const SIDE_ROOT: i32 = 700;
const SIDE_GRID: i32 = 701;

/// A bank-side row posted at `slot` of the deposit grid.
fn side_row<'a>(
    id: i32,
    name: Option<&'a str>,
    count: i32,
    ops: &'a [String],
    slot: i32,
) -> script::native::snapshot_source::ItemRowInput<'a> {
    script::native::snapshot_source::ItemRowInput {
        slot,
        ..item_row(id, name, count, ops, false, -1, SIDE_GRID)
    }
}
fn pack_row<'a>(
    id: i32,
    name: Option<&'a str>,
    count: i32,
    slot: i32,
) -> script::native::snapshot_source::ItemRowInput<'a> {
    script::native::snapshot_source::ItemRowInput {
        slot,
        ..item_row(id, name, count, &[], false, -1, 0)
    }
}

/// The 289 deposit grid's ops.
fn deposit_ops() -> Vec<String> {
    [
        "Deposit-1",
        "Deposit-5",
        "Deposit-10",
        "Deposit-All",
        "Deposit-X",
    ]
    .map(String::from)
    .to_vec()
}

/// The empty fail-closed snapshot; tests override the fields they post.
fn base_snapshot<'a>() -> script::native::snapshot_source::SnapshotInput<'a> {
    script::native::snapshot_source::SnapshotInput {
        tick: 1,
        here: None,
        ingame: true,
        inv: &[],
        inv_size: 0,
        stats: &[],
        booths: &[],
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: false,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: false,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: false,
        ours: false,
        npcs: &[],
        locs: &[],
        players: &[],
        ground: &[],
        equipment: &[],
        chat_open: false,
        chat_continue: false,
        chat_text: None,
        chat_options: &[],
        side_tab: -1,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: None,
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: &[],
        nearest_booth: None,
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
    }
}

const BANK_GAME_COMPONENT: i32 = 600;

fn new_bank_slot(
    source: &str,
    shape: LoadShape,
    named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
) -> bank_slot::BankSlot {
    bank_slot::BankSlot::new(source, shape, None, named_banks)
}

fn empty_named_banks() -> std::sync::Arc<api::named_banks::NamedBankFacts> {
    std::sync::Arc::new(api::named_banks::NamedBankFacts::empty())
}

fn native_loc_view(
    row: &script::native::snapshot_source::SceneEntityInput<'_>,
) -> api::snapshot::LocView {
    api::snapshot::LocView {
        typecode: 0,
        info: 0,
        id: row.id,
        name: row.name.map(str::to_owned),
        description: None,
        actions: row.actions.iter().cloned().map(Some).collect(),
        tile: api::snapshot::WorldTile {
            x: row.x,
            z: row.z,
            level: row.level,
        },
        distance: row.distance,
        layer: api::snapshot::LocLayer::Ground,
        shape: row.shape,
        angle: row.angle,
        width: row.size.max(1),
        length: row.size.max(1),
        footprint_width: row.size.max(1),
        footprint_length: row.size.max(1),
        block_walk: false,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

fn update_native_bank_snapshot(
    snapshot: &mut api::snapshot::GameSnapshot,
    input: &script::native::snapshot_source::SnapshotInput<'_>,
    tick: u64,
    snapshot_generation: i64,
    side_root: i32,
    component_id: i32,
) {
    use api::snapshot::WorldTile;

    bank_slot::update_native_snapshot(
        snapshot,
        input,
        &script::native::snapshot_source::NativeFactsInput {
            bank_snapshot_generation: Some(snapshot_generation),
            side_modal_id: Some(side_root),
            ..Default::default()
        },
        Some(component_id),
    );
    snapshot.seed_ingame(2);
    snapshot.seed_tick(tick as u32);
    // These original isolate fixtures describe an open local scene. Supply its
    // raw collision grid, rather than echoing a preselected approach to native.
    if !input.reach.available {
        if let Some(here) = input.here {
            snapshot.seed_scene(api::snapshot::SceneView {
                available: true,
                base_x: here.x - 52,
                base_z: here.z - 52,
                level: here.level,
                width: 104,
                height: 104,
                collision_flags: vec![0; 104 * 104],
            });
        }
    }

    let mut locs: Vec<_> = input.locs.iter().map(native_loc_view).collect();
    if let Some(booth) = input.nearest_booth.as_ref() {
        if !locs.iter().any(|row| {
            row.id == booth.id
                && row.tile.x == booth.x
                && row.tile.z == booth.z
                && row.tile.level == booth.level
        }) {
            let distance = input.here.map_or(0, |here| {
                (here.x - booth.x).abs().max((here.z - booth.z).abs())
            });
            locs.push(api::snapshot::LocView {
                typecode: 0,
                info: 0,
                id: booth.id,
                name: Some(booth.name.to_owned()),
                description: None,
                actions: vec![Some(booth.op.to_owned())],
                tile: WorldTile {
                    x: booth.x,
                    z: booth.z,
                    level: booth.level,
                },
                distance,
                layer: api::snapshot::LocLayer::Ground,
                shape: 10,
                angle: 0,
                width: 1,
                length: 1,
                footprint_width: 1,
                footprint_length: 1,
                block_walk: false,
                block_range: false,
                active: true,
                animation: -1,
                map_function: -1,
                map_scene: -1,
                force_approach: 0,
            });
        }
    }
    snapshot.seed_locs(locs);
}

fn tick_bank_slot_with_component(
    slot: &mut bank_slot::BankSlot,
    input: &mut script::native::snapshot_source::SnapshotInput<'_>,
    tick: u64,
    snapshot_generation: i64,
    side_root: i32,
    component_id: i32,
    snapshot: &mut api::snapshot::GameSnapshot,
) {
    input.tick = tick;
    update_native_bank_snapshot(
        snapshot,
        input,
        tick,
        snapshot_generation,
        side_root,
        component_id,
    );
    slot.tick(
        tick,
        input,
        &script::native::snapshot_source::NativeFactsInput {
            bank_snapshot_generation: Some(snapshot_generation),
            side_modal_id: Some(side_root),
            ..Default::default()
        },
        snapshot,
    );
}

fn tick_bank_slot(
    slot: &mut bank_slot::BankSlot,
    input: &mut script::native::snapshot_source::SnapshotInput<'_>,
    tick: u64,
    snapshot_generation: i64,
    side_root: i32,
    snapshot: &mut api::snapshot::GameSnapshot,
) {
    let component_id = if input.bank_open {
        BANK_GAME_COMPONENT
    } else {
        -1
    };
    tick_bank_slot_with_component(
        slot,
        input,
        tick,
        snapshot_generation,
        side_root,
        component_id,
        snapshot,
    );
}

fn bank_interaction(action: &script::native::HostAction) -> &script::interact::InteractReq {
    let script::native::HostEffect::Interaction(request) = &action.effect else {
        panic!("expected a native bank interaction");
    };
    request
}

fn accept_bank_interaction(
    slot: &mut bank_slot::BankSlot,
    action: &script::native::HostAction,
    tick: u64,
    accepted: bool,
) {
    let authority = action.authority();
    slot.slot.complete_native_interaction(
        &authority,
        script::native::InteractionReceipt {
            request_id: action.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: action.run(),
                tick,
                sequence: tick,
            },
            accepted,
            chat_since: -1,
        },
    );
}

fn accept_bank_walk(
    slot: &mut bank_slot::BankSlot,
    action: &script::native::HostAction,
    tick: u64,
) {
    let authority = action.authority();
    slot.slot.complete_native_walk(
        &authority,
        script::native::WalkReceipt {
            goal: None,
            request_id: action.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: action.run(),
                tick,
                sequence: tick,
            },
            end: script::native::WalkEnd::Arrived,
            blocked: None,
            detail: None,
            refusal: None,
            assessment: None,
            escape: None,
            prereq_allow: None,
        },
    );
}

/// An in-game, loaded scene: a tile, scene state 2 and every used stat
/// posted — the state in which a compat card may paint (rs2b0t
/// `ScriptRunner.paintBot`).
fn ready_snapshot<'a>() -> script::native::snapshot_source::SnapshotInput<'a> {
    script::native::snapshot_source::SnapshotInput {
        here: Some(script::native::snapshot_source::TileInput {
            x: 3222,
            z: 3222,
            level: 0,
        }),
        scene_state: 2,
        stats: &common::FRESH_STATS,
        ..base_snapshot()
    }
}

fn nearest_booth_input<'a>(
    x: i32,
    z: i32,
    level: i32,
    name: &'a str,
) -> script::native::snapshot_source::NearestBoothInput<'a> {
    script::native::snapshot_source::NearestBoothInput {
        x,
        z,
        level,
        id: 2213,
        name,
        op: "Use-quickly",
    }
}

// (1) Loading a native `tick` noop file adds a JS card under the file stem.
#[test]
fn js_library_load_native_tick_file_adds_card() {
    let dir = scratch("adds_card");
    let path = write_file(&dir, "tickbot.js", NATIVE_TICK);
    let mut lib = test_library(&dir);

    let card = lib.load(&path).expect("native tick file loads");
    assert_eq!(card.name, "tickbot");
    assert_eq!(card.path, path);
    assert_eq!(card.checked.shape(), LoadShape::NativeTick);
    assert_eq!(card.origin, NATIVE_TICK);

    assert_eq!(lib.cards().len(), 1);
    assert_eq!(lib.cards()[0].name, "tickbot");
}

// (2) Same-stem files retain distinct path identities and persisted rows;
// reloading one path updates only that card.
#[test]
fn js_library_same_stem_keeps_paths_distinct_and_same_path_replaces() {
    let dir = scratch("same_name");
    let state = catalogue_state::CatalogueState::default();
    let a = write_file(&dir, "t.js", NATIVE_TICK);
    let sub = scratch("same_name_b");
    let other_origin =
        script_js::native_fixture("export function tick(api) { globalThis.__rs_n = 99 }");
    let b = write_file(&sub, "t.js", &other_origin);
    let mut lib = state.library(dir.join("js-cache"));

    let first = lib.load(&a).unwrap();
    assert_eq!(lib.cards().len(), 1);
    assert_eq!(lib.cards()[0].path, a);

    let card = lib.load(&b).unwrap();
    assert_eq!(card.name, "t"); // same stem keeps the picker name
    assert_eq!(card.path, b);
    assert_ne!(card.origin, NATIVE_TICK);
    assert_ne!(first.identity_key(), card.identity_key());
    assert_eq!(lib.cards().len(), 2, "different paths keep both cards");

    let replacement =
        script_js::native_fixture("export function tick(api) { globalThis.__rs_n = 101 }");
    std::fs::write(&b, &replacement).unwrap();
    let updated = lib.load(&b).unwrap();
    assert_eq!(updated.identity_key(), card.identity_key());
    assert_eq!(updated.origin, replacement);
    assert_eq!(
        lib.cards().len(),
        2,
        "same path updates without duplication"
    );
    let retained = lib.cards().iter().find(|c| c.path == a).unwrap();
    assert_eq!(retained.origin, NATIVE_TICK);

    let rows = state.references().file_cards().unwrap().value;
    assert_eq!(rows.len(), 2);
    for path in [&a, &b] {
        let path = path.to_string_lossy();
        assert_eq!(
            rows.iter()
                .filter(|row| row.path.as_str() == path.as_ref())
                .count(),
            1
        );
    }
    let mut restored = state.library(dir.join("js-cache"));
    restored.restore().unwrap();
    assert_eq!(restored.cards().len(), 2);
    assert!(restored
        .cards()
        .iter()
        .any(|c| c.identity_key() == first.identity_key() && c.origin == NATIVE_TICK));
    assert!(restored
        .cards()
        .iter()
        .any(|c| c.identity_key() == updated.identity_key() && c.origin == replacement));
}

// (3) WalkTo is the only reserved picker id: it is host nav, never a JS
// card.
#[test]
fn js_library_reserved_walk_to_errors() {
    let dir = scratch("reserved");
    let path = write_file(&dir, "WalkTo.js", NATIVE_TICK);
    let mut lib = test_library(&dir);

    let err = lib.load(&path).expect_err("WalkTo is reserved at Load");
    assert!(err.contains("reserved"), "{err}");
    assert!(lib.cards().is_empty());
}

// (3b) Abandoned compiled smoke names are no longer reserved: a file named
// BoneBurier.ts loads Ok under its stem.
#[test]
fn js_library_load_bone_burier_named_file_is_ok() {
    let dir = scratch("bone_burier");
    let path = write_file(&dir, "BoneBurier.ts", CLASS_TS_FIXTURE);
    let mut lib = test_library(&dir);

    let card = lib.load(&path).expect("BoneBurier.ts is not reserved");
    assert_eq!(card.name, "BoneBurier");
    assert_eq!(card.checked.shape(), LoadShape::CompatClass);
    assert_eq!(lib.cards().len(), 1);

    let native = write_file(&dir, "BoneBurier.js", NATIVE_TICK);
    let card = lib.load(&native).expect("BoneBurier.js is not reserved");
    assert_eq!(card.name, "BoneBurier");
    assert_eq!(card.checked.shape(), LoadShape::NativeTick);
    assert_eq!(
        lib.cards().len(),
        2,
        "different extensions are different paths"
    );
    let ts = lib.cards().iter().find(|c| c.path == path).unwrap();
    assert_eq!(ts.checked.shape(), LoadShape::CompatClass);
    assert_ne!(ts.identity_key(), card.identity_key());
}

// (4) Non-bot shapes and unreadable files are rejected at Load.
#[test]
fn js_library_rejects_non_bot_shape_and_missing_file() {
    let dir = scratch("rejects");
    let plain = write_file(&dir, "plain.js", "const x = 1 + 1;");
    let mut lib = test_library(&dir);

    let err = lib.load(&plain).expect_err("not a bot shape");
    assert!(err.contains("shape") || err.contains("bot"), "{err}");
    assert!(lib.cards().is_empty());

    let missing = dir.join("nope.js");
    assert!(lib.load(&missing).is_err());
}

// (4b) Restoring from the persisted store re-reads the file and the shape.
#[test]
fn js_library_restore_reads_persisted_paths() {
    let dir = scratch("restore");
    let path = write_file(&dir, "tickbot.js", NATIVE_TICK);
    let state = catalogue_state::CatalogueState::default();
    {
        let mut lib = state.library(dir.join("js-cache"));
        lib.load(&path).unwrap();
    }
    let mut lib = state.library(dir.join("js-cache"));
    lib.restore().unwrap();
    assert_eq!(lib.cards().len(), 1);
    assert_eq!(lib.cards()[0].name, "tickbot");
    assert_eq!(lib.cards()[0].checked.shape(), LoadShape::NativeTick);
    assert_eq!(lib.cards()[0].source, ScriptSource::File);
    assert_eq!(lib.cards()[0].origin, NATIVE_TICK);
}

// (5) The brief's native fixture: spawn ticks the JS through the `api`
// object, `probe` reads `_n` back, `join` stops the thread.
#[test]
fn isolate_spawn_ticks_probe_and_joins() {
    let iso = LoadIsolate::spawn(NATIVE_TICK.to_string(), LoadShape::NativeTick, vec![])
        .expect("spawn native isolate");
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    iso.on_game_tick(3);
    let n = iso.probe("__rs_n").expect("native counter readable");
    assert_eq!(n, 3, "three ticks reached the JS tick function");
    iso.join();
}
#[test]
fn isolate_timer_api_fails_as_a_script_error_and_survives() {
    let iso = spawn_ready(
        script_js::native_fixture(
            r#"
export function tick() {
    globalThis.__before_timer = (globalThis.__before_timer || 0) + 1;
    try { globalThis.setTimeout(() => {}, 0); } catch (e) { (globalThis.__timer_errors ||= []).push(String(e)); }
    try { setInterval(() => {}, 0); } catch (e) { globalThis.__timer_errors.push(String(e)); }
    try { clearTimeout(0); } catch (e) { globalThis.__timer_errors.push(String(e)); }
    try { clearInterval(0); } catch (e) { globalThis.__timer_errors.push(String(e)); }
    try { new Function("setTimeout(() => {}, 0)")(); } catch (e) { globalThis.__timer_errors.push(String(e)); }
}
"#,
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("globalThis.__before_timer").unwrap(),
        serde_json::json!(1)
    );
    let timer_errors = iso
        .probe("globalThis.__timer_errors")
        .expect("timer errors should be collected");
    let timer_errors = timer_errors.as_array().expect("timer errors array");
    assert_eq!(timer_errors.len(), 5, "each timer API should throw once");
    assert!(
        timer_errors.iter().all(|error| {
            error.as_str().is_some_and(|error| {
                error.contains("unavailable in 274bot isolates; use Execution.delayTicks")
            })
        }),
        "timer rejection should be observable: {timer_errors:?}"
    );
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("globalThis.__before_timer").unwrap(),
        serde_json::json!(2),
        "a timer call must not kill the isolate thread"
    );
    iso.join();
}

// (5b) Compat defineBot fixture: the injected shim lets the module load,
// and ticks run `create()`'s `loop()` without throwing.
#[test]
fn isolate_spawn_compat_fixture_ticks_and_joins() {
    let iso = LoadIsolate::spawn(
        COMPAT_FIXTURE.to_string(),
        LoadShape::CompatDefineBot,
        vec![],
    )
    .expect("spawn compat isolate");
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let _ = iso.probe("__rs_tick"); // round-trip: both ticks finished first
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("error")),
        "compat loop ran clean: {logs:?}"
    );
    iso.join();
}

// (5c) Pause ignores ticks; resume continues; join returns.
#[test]
fn isolate_pause_ignores_ticks_and_resume_continues() {
    let iso = spawn_ready(NATIVE_TICK.to_string(), LoadShape::NativeTick, vec![]);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__rs_n").unwrap(),
        1,
        "the pre-Pause tick settles before the Pause boundary"
    );
    iso.pause();
    iso.probe("true").unwrap();
    iso.on_game_tick(2);
    iso.on_game_tick(3);
    let n = iso.probe("__rs_n").unwrap();
    assert_eq!(n, 1, "paused ticks do not run");
    iso.resume();
    iso.on_game_tick(4);
    let n = iso.probe("__rs_n").unwrap();
    assert_eq!(n, 2, "resume re-arms tick dispatch");
    iso.join();
}

fn pause_after_execution_entry(iso: &LoadIsolate) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !iso.execution_active() {
        assert!(Instant::now() < deadline, "tick never entered execution");
        thread::yield_now();
    }
    thread::sleep(Duration::from_millis(15));
    iso.pause();
    iso.probe("true")
        .expect("Pause settles the active execution");
}

#[test]
fn pause_allows_an_in_budget_sync_tick_to_finish() {
    let iso = spawn_ready(
        script_js::native_fixture(
            "export function tick() {
            globalThis.__entered = (globalThis.__entered || 0) + 1;
            const start = Date.now();
            while (Date.now() - start < 300) {}
            globalThis.__finished = (globalThis.__finished || 0) + 1;
        }",
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    pause_after_execution_entry(&iso);
    assert_eq!(iso.probe("__finished || 0").unwrap(), 1);
    iso.resume();
    iso.probe("true").unwrap();
    iso.on_game_tick(2);
    assert_eq!(iso.probe("__finished || 0").unwrap(), 2);
    iso.join();
}

#[test]
fn pause_allows_an_in_budget_async_compat_loop_to_resume() {
    let iso = spawn_ready(
        "export default class T extends LoopingBot {
            async loop() {
                globalThis.__loops = (globalThis.__loops || 0) + 1;
                await Promise.resolve();
                globalThis.__continued = (globalThis.__continued || 0) + 1;
                const start = Date.now();
                while (Date.now() - start < 300) {}
                globalThis.__done = (globalThis.__done || 0) + 1;
            }
        }"
        .into(),
        LoadShape::CompatClass,
        vec![],
    );
    iso.on_game_tick(1);
    pause_after_execution_entry(&iso);
    assert_eq!(iso.probe("__done || 0").unwrap(), 1);
    iso.resume();
    iso.probe("true").unwrap();
    iso.on_game_tick(2);
    assert_eq!(iso.probe("__done || 0").unwrap(), 2);
    iso.join();
}

#[test]
fn pause_allows_an_in_budget_async_native_tick_to_resume() {
    let iso = spawn_ready(
        script_js::native_fixture(
            "export async function tick() {
            globalThis.__ticks = (globalThis.__ticks || 0) + 1;
            await Promise.resolve();
            globalThis.__continued = (globalThis.__continued || 0) + 1;
            const start = Date.now();
            while (Date.now() - start < 300) {}
            globalThis.__done = (globalThis.__done || 0) + 1;
        }",
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    pause_after_execution_entry(&iso);
    assert_eq!(iso.probe("__done || 0").unwrap(), 1);
    iso.resume();
    iso.probe("true").unwrap();
    iso.on_game_tick(2);
    assert_eq!(iso.probe("__done || 0").unwrap(), 2);
    iso.join();
}

const CUT_TRACKING: &str = r#"
function __spin() { const start = Date.now(); while (Date.now() - start < 5000) {} }
function __enter() {
    const entry = (globalThis.__entries = (globalThis.__entries || 0) + 1);
    globalThis.__active = (globalThis.__active || 0) + 1;
    globalThis.__maxActive = Math.max(globalThis.__maxActive || 0, globalThis.__active);
    return entry;
}
function __leave() {
    globalThis.__active -= 1;
    globalThis.__done = (globalThis.__done || 0) + 1;
}
"#;

fn h_probe_source(case: &str, v2: bool) -> String {
    let imports = "import { BotHost } from '../../runtime/BotHost.js'; \
                   import { Execution } from '../../api/execution/Execution.js';";
    let body = match (case, v2) {
        ("H1", false) => {
            r#"
let __wake;
const __gate = new Promise((resolve) => { __wake = resolve; });
(async () => { await __gate; __spin(); globalThis.__sideDone = true; })();
export default class T extends LoopingBot {
    async loop() {
        const entry = __enter();
        if (entry === 1) {
            await Execution.delayTicks(2);
            __wake();
            await Execution.delayTicks(4);
        } else {
            await Execution.delayTicks(10);
        }
        __leave();
    }
}"#
        }
        ("H1", true) => {
            r#"
let __wake;
const __gate = new Promise((resolve) => { __wake = resolve; });
(async () => { await __gate; __spin(); globalThis.__sideDone = true; })();
export async function tick() {
    const entry = __enter();
    if (entry === 1) {
        await Execution.delayTicks(2);
        __wake();
        await Execution.delayTicks(4);
    } else {
        await Execution.delayTicks(10);
    }
    __leave();
}"#
        }
        ("H1b", false) => {
            r#"
async function __helper() { await null; __spin(); globalThis.__helperDone = true; }
export default class T extends LoopingBot {
    async loop() {
        const entry = __enter();
        if (entry === 1) await Execution.delayTicks(1);
        else if (entry === 2) { __helper(); await Execution.delayTicks(4); }
        else await Execution.delayTicks(10);
        __leave();
    }
}"#
        }
        ("H1b", true) => {
            r#"
async function __helper() { await null; __spin(); globalThis.__helperDone = true; }
export async function tick() {
    const entry = __enter();
    if (entry === 1) await Execution.delayTicks(2);
    else if (entry === 2) { __helper(); await Execution.delayTicks(4); }
    else await Execution.delayTicks(10);
    __leave();
}"#
        }
        ("H3", false) => {
            r#"
let __release = null;
export default class T extends LoopingBot {
    onStart() {
        BotHost.addTickListener(() => {
            if (globalThis.__rs2b0t_host.tick === 8 && __release) {
                const release = __release;
                __release = null;
                release();
            }
        });
    }
    async loop() {
        const entry = __enter();
        if (entry === 1) {
            (async () => {
                await Execution.delayTicks(2);
                __spin();
                globalThis.__sideDone = true;
            })();
            await new Promise((resolve) => { __release = resolve; });
        } else {
            await Execution.delayTicks(10);
        }
        __leave();
    }
}"#
        }
        ("H3", true) => {
            r#"
let __release = null;
BotHost.addTickListener(() => {
    if (globalThis.__rs2b0t_host.tick === 8 && __release) {
        const release = __release;
        __release = null;
        release();
    }
});
export async function tick() {
    const entry = __enter();
    if (entry === 1) {
        (async () => {
            await Execution.delayTicks(2);
            __spin();
            globalThis.__sideDone = true;
        })();
        await new Promise((resolve) => { __release = resolve; });
    } else {
        await Execution.delayTicks(10);
    }
    __leave();
}"#
        }
        _ => unreachable!("unknown H probe"),
    };
    let source = [imports, CUT_TRACKING, body].concat();
    if v2 {
        script_js::native_fixture(&source)
    } else {
        source
    }
}

fn h2_probe_source(v2: bool, background_delay: u64) -> String {
    let imports = "import { Execution } from '../../api/execution/Execution.js';";
    let body = if v2 {
        format!(
            r#"
export async function tick() {{
    const entry = __enter();
    if (entry === 1) {{
        (async () => {{
            for (;;) {{
                await Execution.delayTicks({background_delay});
                globalThis.__bg = (globalThis.__bg || 0) + 1;
            }}
        }})();
    }}
    await Execution.delayTicks(2);
    if (entry === 1) {{
        globalThis.__active -= 1;
        __spin();
        globalThis.__active += 1;
    }}
    __leave();
}}"#
        )
    } else {
        format!(
            r#"
export default class T extends LoopingBot {{
    onStart() {{
        (async () => {{
            for (;;) {{
                await Execution.delayTicks({background_delay});
                globalThis.__bg = (globalThis.__bg || 0) + 1;
            }}
        }})();
    }}
    async loop() {{
        const entry = __enter();
        await Execution.delayTicks(2);
        if (entry === 1) {{
            globalThis.__active -= 1;
            __spin();
            globalThis.__active += 1;
        }}
        __leave();
    }}
}}"#
        )
    };
    let source = [imports, CUT_TRACKING, &body].concat();
    if v2 {
        script_js::native_fixture(&source)
    } else {
        source
    }
}

fn dispatch_slot_tick(slot: &mut SlotScript, driver: &mut NullDriver, tick: u64) {
    slot.on_game_tick(&mut ScriptCtx {
        driver,
        tick,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: script::CompiledTick::default(),
    });
}

fn drive_until_runaway(slot: &mut SlotScript, driver: &mut NullDriver, next_tick: &mut u64) -> u64 {
    for _ in 0..12 {
        let tick = *next_tick;
        *next_tick += 1;
        let (before, _) = slot.surface_execution_sequence();
        dispatch_slot_tick(slot, driver, tick);
        let entry_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let (execution, active) = slot.surface_execution_sequence();
            if execution != before {
                if !active {
                    break;
                }
                let runaway_deadline = Instant::now() + Duration::from_millis(400);
                while slot.surface_execution_active() && Instant::now() < runaway_deadline {
                    thread::yield_now();
                }
                if slot.surface_execution_active() {
                    return tick;
                }
                break;
            }
            assert!(
                Instant::now() < entry_deadline,
                "tick {tick} never entered the isolate"
            );
            thread::yield_now();
        }
    }
    panic!("probe never entered its runaway execution");
}

fn wait_for_cut_restart(
    slot: &mut SlotScript,
    previous_generation: u64,
    expected: script::RunState,
) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut logs = Vec::new();
    while Instant::now() < deadline {
        slot.observe_lifecycle();
        logs.extend(slot.take_pending_logs());
        if slot.runtime_generation() > previous_generation && slot.state() == expected {
            return logs;
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!(
        "cut did not recreate the script: state={:?}, generation={}, error={:?}, logs={logs:?}",
        slot.state(),
        slot.runtime_generation(),
        slot.last_error()
    );
}

fn assert_cut_restarts(source: String, shape: LoadShape, pause: bool, label: &str) {
    let mut slot = SlotScript::new();
    start_js_surface(&mut slot, source, shape).expect("start script for runaway restart test");
    wait_slot_state(&mut slot, script::RunState::Running);
    let generation = slot.runtime_generation();
    let mut driver = NullDriver::default();
    let mut next_tick = 1;
    drive_until_runaway(&mut slot, &mut driver, &mut next_tick);

    let expected = if pause {
        slot.pause();
        script::RunState::Paused
    } else {
        thread::sleep(Duration::from_millis(560));
        dispatch_slot_tick(&mut slot, &mut driver, next_tick);
        next_tick += 1;
        script::RunState::Running
    };
    let logs = wait_for_cut_restart(&mut slot, generation, expected);
    let owner = if pause { "Pause deadline" } else { "watchdog" };
    assert!(
        logs.iter()
            .any(|line| line.contains("runaway execution interrupted by") && line.contains(owner)),
        "{label}: missing cut log: {logs:?}"
    );
    assert_eq!(
        slot.runtime_generation(),
        generation + 1,
        "{label}: exactly one recreate"
    );
    if pause {
        assert_eq!(slot.state(), script::RunState::Paused, "{label}");
        slot.resume();
        assert_eq!(slot.state(), script::RunState::Running, "{label}");
    }

    dispatch_slot_tick(&mut slot, &mut driver, next_tick);
    slot.probe("true").expect("fresh runtime must answer");
    assert_eq!(
        slot.probe("globalThis.__entries || 0")
            .expect("read entry count from restarted runtime"),
        1,
        "{label}: entries must advance in the fresh runtime"
    );
    assert_eq!(
        slot.probe("globalThis.__maxActive || 0")
            .expect("read active lifecycle count from restarted runtime"),
        1,
        "{label}: fresh runtime must keep one lifecycle flight"
    );
    slot.stop();
    wait_slot_state(&mut slot, script::RunState::Idle);
}

#[test]
fn lifecycle_side_continuation_cuts_restart_the_script_single_flight() {
    for case in ["H1", "H1b", "H3"] {
        for v2 in [false, true] {
            for pause in [false, true] {
                let label = format!(
                    "{case}-{}-{}",
                    if v2 { "v2" } else { "compat" },
                    if pause { "pause" } else { "watchdog" }
                );
                assert_cut_restarts(
                    h_probe_source(case, v2),
                    if v2 {
                        LoadShape::NativeTick
                    } else {
                        LoadShape::CompatClass
                    },
                    pause,
                    &label,
                );
            }
        }
    }
}

#[test]
fn background_waiters_do_not_wedge_cut_restart() {
    for (name, delay) in [("H2-bg", 1), ("H2s", 5)] {
        for v2 in [false, true] {
            for pause in [false, true] {
                let label = format!(
                    "{name}-{}-{}",
                    if v2 { "v2" } else { "compat" },
                    if pause { "pause" } else { "watchdog" }
                );
                assert_cut_restarts(
                    h2_probe_source(v2, delay),
                    if v2 {
                        LoadShape::NativeTick
                    } else {
                        LoadShape::CompatClass
                    },
                    pause,
                    &label,
                );
            }
        }
    }
}

#[test]
fn dispatch_watchdog_uses_active_execution_start_and_tick() {
    let source = script_js::native_fixture(
        &[
            CUT_TRACKING,
            "export function tick() { if (globalThis.__rs2b0t_host.tick === 3) __spin(); }",
        ]
        .concat(),
    );
    let mut slot = SlotScript::new();
    start_js_surface(&mut slot, source, LoadShape::NativeTick).unwrap();
    wait_slot_state(&mut slot, script::RunState::Running);
    let generation = slot.runtime_generation();
    let mut driver = NullDriver::default();
    for tick in 1..=3 {
        dispatch_slot_tick(&mut slot, &mut driver, tick);
        if tick < 3 {
            slot.probe("true").unwrap();
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while !slot.surface_execution_active() {
        assert!(Instant::now() < deadline, "runaway tick 3 never entered");
        thread::yield_now();
    }
    let observed = Instant::now();
    thread::sleep(Duration::from_millis(560));
    dispatch_slot_tick(&mut slot, &mut driver, 4);
    // Watchdog must fire on the active execution horizon (~600ms from tick 3
    // start), not on a later cadence dispatch. Poll for the cut log before
    // waiting on generation bump so parallel load on cut-restart does not
    // inflate this timing budget.
    let log_deadline = observed + Duration::from_millis(1000);
    let mut logs = Vec::new();
    while Instant::now() < log_deadline {
        slot.observe_lifecycle();
        logs.extend(slot.take_pending_logs());
        if logs
            .iter()
            .any(|line| line.contains("tick 3: runaway execution interrupted by watchdog"))
        {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        logs.iter()
            .any(|line| { line.contains("tick 3: runaway execution interrupted by watchdog") }),
        "watchdog blamed the wrong dispatch within {:?}: {logs:?}",
        observed.elapsed()
    );
    assert!(
        observed.elapsed() < Duration::from_millis(1000),
        "watchdog was cadence-delayed: {:?}",
        observed.elapsed()
    );
    logs.extend(wait_for_cut_restart(
        &mut slot,
        generation,
        script::RunState::Running,
    ));
    slot.stop();
    wait_slot_state(&mut slot, script::RunState::Idle);
}

#[test]
fn repeated_cut_restarts_are_bounded() {
    let source = script_js::native_fixture(
        &[
            CUT_TRACKING,
            "export function tick() { __enter(); __spin(); }",
        ]
        .concat(),
    );
    let mut slot = SlotScript::new();
    start_js_surface(&mut slot, source, LoadShape::NativeTick).unwrap();
    wait_slot_state(&mut slot, script::RunState::Running);
    let mut driver = NullDriver::default();
    let mut next_tick = 1;

    for cut in 1..=3 {
        let generation = slot.runtime_generation();
        drive_until_runaway(&mut slot, &mut driver, &mut next_tick);
        thread::sleep(Duration::from_millis(560));
        dispatch_slot_tick(&mut slot, &mut driver, next_tick);
        next_tick += 1;
        if cut < 3 {
            let logs = wait_for_cut_restart(&mut slot, generation, script::RunState::Running);
            assert!(
                logs.iter()
                    .any(|line| line.contains("runaway execution interrupted by watchdog")),
                "cut {cut}: {logs:?}"
            );
        } else {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut logs = Vec::new();
            while slot.state() != script::RunState::Error && Instant::now() < deadline {
                slot.observe_lifecycle();
                logs.extend(slot.take_pending_logs());
                thread::sleep(Duration::from_millis(2));
            }
            logs.extend(slot.take_pending_logs());
            assert_eq!(slot.state(), script::RunState::Error, "{logs:?}");
            assert!(
                slot.last_error()
                    .is_some_and(|error| error.contains("3 runaway JavaScript cuts")),
                "visible bounded-restart error missing: {:?}, {logs:?}",
                slot.last_error()
            );
            assert!(
                logs.iter()
                    .any(|line| line.contains("3 runaway JavaScript cuts")),
                "bounded-restart error missing from logs: {logs:?}"
            );
        }
    }
}

// P17/P17b: when an unrelated host wait resumes and is interrupted while a
// lifecycle future is still parked, the cut is ambiguous. It must be reported,
// but must not reset the parked lifecycle runner and admit a second flight.
fn assert_side_continuation_interrupt_keeps_lifecycle_single_flight(
    source: impl AsRef<str>,
    shape: LoadShape,
    pause: bool,
) {
    let iso = spawn_ready(source.as_ref().to_string(), shape, vec![]);
    iso.on_game_tick(1);
    iso.probe("true")
        .expect("first lifecycle call parks on its long wait");
    assert_eq!(
        iso.probe("__entries")
            .expect("read entries after side continuation"),
        1
    );

    // Tick 2 settles only the side wait. Its continuation runs long enough
    // for either Pause's shared runaway bound or the dispatch watchdog.
    iso.on_game_tick(2);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !iso.execution_active() {
        assert!(
            Instant::now() < deadline,
            "side continuation never entered execution"
        );
        thread::yield_now();
    }
    thread::sleep(Duration::from_millis(20));
    if pause {
        iso.pause();
        iso.probe("true")
            .expect("Pause must settle the ambiguous interruption");
        iso.resume();
        iso.probe("true").expect("Resume must be observed");
    } else {
        thread::sleep(Duration::from_millis(650));
        iso.on_game_tick(3);
        iso.probe("true")
            .expect("watchdog must settle the ambiguous interruption");
    }

    let first = if pause { 3 } else { 4 };
    for tick in first..=7 {
        iso.on_game_tick(tick);
        iso.probe("true")
            .expect("settle next side-continuation tick");
    }
    assert_eq!(
        iso.probe("__maxActive")
            .expect("read active side-continuation count"),
        1,
        "an ambiguous cut must not reset the parked lifecycle flight"
    );
    assert_eq!(
        iso.probe("__entries")
            .expect("read side-continuation entry count"),
        2,
        "the next lifecycle call starts only after the original settles"
    );
    assert_eq!(
        iso.probe("__done")
            .expect("read completed side-continuation count"),
        1
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("runaway execution interrupted")),
        "{logs:?}"
    );
    assert!(
        logs.iter().all(|line| {
            !line.contains("runaway loop interrupted") && !line.contains("runaway tick interrupted")
        }),
        "the side continuation must not inherit lifecycle ownership: {logs:?}"
    );
    iso.join();
}

fn side_continuation_compat_source() -> &'static str {
    r#"
import { BotHost } from '../../runtime/BotHost.js';
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    onStart() {
        BotHost.addTickListener(() => {
            if (globalThis.__rs2b0t_host.tick !== 2 || globalThis.__sideStarted) return;
            globalThis.__sideStarted = true;
            (async () => {
                await Execution.delayTicks(0);
                const start = Date.now();
                while (Date.now() - start < 900) {}
                globalThis.__sideDone = true;
            })();
        });
    }
    async loop() {
        const entry = (globalThis.__entries = (globalThis.__entries || 0) + 1);
        globalThis.__active = (globalThis.__active || 0) + 1;
        globalThis.__maxActive = Math.max(globalThis.__maxActive || 0, globalThis.__active);
        if (entry === 1) await Execution.delayTicks(5);
        else await Execution.delayTicks(10);
        globalThis.__active -= 1;
        globalThis.__done = (globalThis.__done || 0) + 1;
    }
}
"#
}

fn side_continuation_v2_source() -> String {
    script_js::native_fixture(
        r#"
import { Execution } from '../../api/execution/Execution.js';
export async function tick() {
    const entry = (globalThis.__entries = (globalThis.__entries || 0) + 1);
    globalThis.__active = (globalThis.__active || 0) + 1;
    globalThis.__maxActive = Math.max(globalThis.__maxActive || 0, globalThis.__active);
    if (entry === 1) {
        (async () => {
            await Execution.delayTicks(1);
            const start = Date.now();
            while (Date.now() - start < 900) {}
            globalThis.__sideDone = true;
        })();
        await Execution.delayTicks(5);
    } else {
        await Execution.delayTicks(10);
    }
    globalThis.__active -= 1;
    globalThis.__done = (globalThis.__done || 0) + 1;
}
"#,
    )
}

#[test]
fn pause_interrupt_in_side_wait_keeps_compat_loop_single_flight() {
    assert_side_continuation_interrupt_keeps_lifecycle_single_flight(
        side_continuation_compat_source(),
        LoadShape::CompatClass,
        true,
    );
}

#[test]
fn watchdog_interrupt_in_side_wait_keeps_compat_loop_single_flight() {
    assert_side_continuation_interrupt_keeps_lifecycle_single_flight(
        side_continuation_compat_source(),
        LoadShape::CompatClass,
        false,
    );
}

#[test]
fn pause_interrupt_in_side_wait_keeps_v2_tick_single_flight() {
    assert_side_continuation_interrupt_keeps_lifecycle_single_flight(
        side_continuation_v2_source(),
        LoadShape::NativeTick,
        true,
    );
}

#[test]
fn watchdog_interrupt_in_side_wait_keeps_v2_tick_single_flight() {
    assert_side_continuation_interrupt_keeps_lifecycle_single_flight(
        side_continuation_v2_source(),
        LoadShape::NativeTick,
        false,
    );
}

fn assert_interrupt_in_paint_keeps_compat_single_flight(pause: bool) {
    let iso = spawn_ready(
        r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async loop() {
        const entry = (globalThis.__entries = (globalThis.__entries || 0) + 1);
        globalThis.__active = (globalThis.__active || 0) + 1;
        globalThis.__maxActive = Math.max(globalThis.__maxActive || 0, globalThis.__active);
        if (entry === 1) await Execution.delayTicks(3);
        globalThis.__done = (globalThis.__done || 0) + 1;
        globalThis.__active -= 1;
    }
    onPaint() {
        if (globalThis.__rs2b0t_host.tick === 2) {
            const start = Date.now();
            while (Date.now() - start < 900) {}
        }
    }
}
"#
        .into(),
        LoadShape::CompatClass,
        vec![],
    );
    iso.on_game_tick(1);
    iso.probe("true").expect("first compat loop parks");
    assert_eq!(
        iso.probe("__entries")
            .expect("read entries after compat paint interruption"),
        1
    );

    iso.on_game_tick(2);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !iso.execution_active() {
        assert!(Instant::now() < deadline, "paint callback never entered");
        thread::yield_now();
    }
    if pause {
        iso.pause();
        iso.probe("true")
            .expect("Pause must settle the interrupted paint callback");
        iso.resume();
        iso.probe("true").expect("Resume must be observed");
        iso.on_game_tick(3);
        iso.probe("true")
            .expect("settle resumed compat paint callback");
    } else {
        thread::sleep(Duration::from_millis(650));
        iso.on_game_tick(3);
        iso.probe("true")
            .expect("watchdog must settle the interrupted paint callback");
    }
    for tick in 4..=5 {
        iso.on_game_tick(tick);
        iso.probe("true").expect("settle next compat paint tick");
    }

    assert_eq!(
        iso.probe("__entries")
            .expect("read entries after compat paint interruption"),
        2,
        "paint interruption must not reset the parked loop"
    );
    assert_eq!(
        iso.probe("__done")
            .expect("read completed compat paint count"),
        2
    );
    assert_eq!(
        iso.probe("__maxActive")
            .expect("read active compat paint count"),
        1,
        "the parked loop must remain single-flight"
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("runaway execution interrupted")),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .all(|line| !line.contains("runaway loop interrupted")),
        "paint must not be attributed to the parked loop: {logs:?}"
    );
    iso.join();
}

#[test]
fn pause_interrupt_in_paint_keeps_compat_loop_single_flight() {
    assert_interrupt_in_paint_keeps_compat_single_flight(true);
}

#[test]
fn watchdog_interrupt_in_paint_keeps_compat_loop_single_flight() {
    assert_interrupt_in_paint_keeps_compat_single_flight(false);
}

#[test]
fn pause_interrupt_in_tick_listener_does_not_restart_pending_on_start() {
    let iso = spawn_ready(
        r#"
import { BotHost } from '../../runtime/BotHost.js';
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async onStart() {
        globalThis.__startBegan = (globalThis.__startBegan || 0) + 1;
        BotHost.addTickListener(() => {
            if (globalThis.__rs2b0t_host.tick === 2) {
                const start = Date.now();
                while (Date.now() - start < 900) {}
            }
        });
        await Execution.delayTicks(3);
        globalThis.__started = (globalThis.__started || 0) + 1;
    }
    loop() { globalThis.__loops = (globalThis.__loops || 0) + 1; }
}
"#
        .into(),
        LoadShape::CompatClass,
        vec![],
    );
    iso.on_game_tick(1);
    iso.probe("true").expect("onStart parks on its host wait");
    assert_eq!(iso.probe("__startBegan").unwrap(), 1);

    iso.on_game_tick(2);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !iso.execution_active() {
        assert!(Instant::now() < deadline, "listener tick never entered");
        thread::yield_now();
    }
    iso.pause();
    iso.probe("true")
        .expect("Pause must settle the interrupted listener");
    iso.resume();
    iso.probe("true").expect("Resume must be observed");
    for tick in 3..=5 {
        iso.on_game_tick(tick);
        iso.probe("true").unwrap();
    }

    assert_eq!(
        iso.probe("__startBegan").unwrap(),
        1,
        "listener interruption must not invoke onStart twice"
    );
    assert_eq!(iso.probe("__started").unwrap(), 1);
    assert!(
        iso.probe("__loops || 0").unwrap().as_u64().unwrap_or(0) >= 1,
        "loop must run after the original onStart settles"
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("runaway execution interrupted")),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .all(|line| !line.contains("runaway onStart interrupted")),
        "listener must not be attributed to onStart: {logs:?}"
    );
    iso.join();
}

#[test]
fn queued_pause_resume_tick_pause_keeps_final_pause_intent() {
    let iso = spawn_ready(
        script_js::native_fixture(
            "export function tick() {
            globalThis.__entries = (globalThis.__entries || 0) + 1;
            if (globalThis.__entries === 1) {
                const start = Date.now();
                while (Date.now() - start < 35) {}
            } else {
                for (;;) {}
            }
        }",
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !iso.execution_active() {
        assert!(Instant::now() < deadline, "first tick never entered");
        thread::yield_now();
    }
    iso.pause();
    iso.resume();
    iso.on_game_tick(2);
    iso.pause();
    assert!(
        iso.execution_active(),
        "fixture tick ended before the command interleaving was queued"
    );

    // The probe is a FIFO barrier behind the final Pause command. Unlike a
    // fixed sleep or sampling the gap between executions, its reply proves
    // the isolate consumed the final intent before the test resumes it.
    assert_eq!(
        iso.probe("__entries").unwrap(),
        1,
        "the runaway second tick must have been refused"
    );
    iso.resume();
    iso.join();
}

#[test]
fn pause_does_not_cut_off_an_in_budget_on_start() {
    let iso = spawn_ready(
        "export default class T extends LoopingBot {
            onStart() {
                globalThis.__startEntered = (globalThis.__startEntered || 0) + 1;
                const start = Date.now();
                while (Date.now() - start < 300) {}
                globalThis.__startDone = (globalThis.__startDone || 0) + 1;
            }
            loop() { globalThis.__loops = (globalThis.__loops || 0) + 1; }
        }"
        .into(),
        LoadShape::CompatClass,
        vec![],
    );
    iso.on_game_tick(1);
    pause_after_execution_entry(&iso);
    assert_eq!(iso.probe("__startDone || 0").unwrap(), 1);
    iso.resume();
    iso.probe("true").unwrap();
    iso.on_game_tick(2);
    assert_eq!(iso.probe("__startDone || 0").unwrap(), 1);
    assert!(iso.probe("__loops || 0").unwrap().as_u64().unwrap_or(0) >= 1);
    iso.join();
}

// (5d) A second spawn after join works (isolate lifecycle is not one-shot).
#[test]
fn isolate_join_returns_and_isolates_are_reusable() {
    let iso = LoadIsolate::spawn(NATIVE_TICK.to_string(), LoadShape::NativeTick, vec![]).unwrap();
    iso.on_game_tick(1);
    iso.join();

    let iso = LoadIsolate::spawn(NATIVE_TICK.to_string(), LoadShape::NativeTick, vec![]).unwrap();
    iso.on_game_tick(2);
    let n = iso.probe("__rs_n").unwrap();
    assert_eq!(n, 1, "fresh isolate, fresh api");
    iso.join();
}

// `this.log` lands on the isolate log (host handle `log[]` forwarded
// after the tick) so BOT_DEBUG / the panel can see script-side lines.
#[test]
fn isolate_forwards_this_log() {
    let src = "export default class T extends LoopingBot { loop() { this.log('bury ok'); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().any(|l| l.contains("bury ok")),
        "this.log must reach drain_logs: {logs:?}"
    );
    iso.join();
}

// Task 12 fix 3 — `LoopingBot.on` stores IPC subscriptions; `chat.message`
// is selected by the Rust-posted ring-head sequence and carries the native
// type/username projection. Unknown names subscribe and never fire.
#[test]
fn isolate_looping_bot_on_does_not_throw_and_taskbot_still_adds() {
    let src = r#"
export default class T extends TaskBot {
    onStart() {
        this.on('chat.message', () => {});
        this.on('skill.xp', () => {});
        this.add({ validate() { return false; }, execute() {} });
        globalThis.__added = this._tasks.length;
    }
    loop() {}
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let added = iso.probe("__added").unwrap();
    assert_eq!(added, 1, "this.on must not throw before this.add");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !is_throw_shaped_log(l)),
        "this.on must not throw: {logs:?}"
    );
    iso.join();
}

#[test]
fn isolate_chat_message_projects_native_identity_and_sequence() {
    let src = r#"
export default class T extends LoopingBot {
    onStart() {
        globalThis.__chat = [];
        this.on('chat.message', (e) => {
            globalThis.__chat.push({type: e.type, username: e.username, text: e.text});
        });
    }
    loop() {}
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    // Establish the initial producer baseline before posting a new line.
    let mut snap = base_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(iso.probe("__chat.length").unwrap().as_i64(), Some(0));

    let lines = [script::native::snapshot_source::ChatLineInput {
        seq: 11,
        text: "wishes to trade with you.",
        type_: 4,
        username: Some("Partner"),
    }];
    snap.chat_lines = &lines;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let _ = iso.probe("1 + 1");
    assert_eq!(iso.probe("__chat.length").unwrap().as_i64(), Some(1));
    assert_eq!(iso.probe("__chat[0]").unwrap()["type"], 4);
    assert_eq!(iso.probe("__chat[0]").unwrap()["username"], "Partner");
    assert_eq!(
        iso.probe("__chat[0]").unwrap()["text"],
        "wishes to trade with you."
    );

    // Same body, new native sequence is a new event; same sequence is not.
    let repeat = [script::native::snapshot_source::ChatLineInput {
        seq: 12,
        text: "wishes to trade with you.",
        type_: 4,
        username: Some("Partner"),
    }];
    snap.chat_lines = &repeat;
    snap.tick = 3;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(3);
    let _ = iso.probe("1 + 1");
    assert_eq!(iso.probe("__chat.length").unwrap().as_i64(), Some(2));

    snap.tick = 4;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(4);
    let _ = iso.probe("1 + 1");
    assert_eq!(iso.probe("__chat.length").unwrap().as_i64(), Some(2));
    iso.join();
}

#[test]
fn isolate_chat_offline_retained_line_is_not_delivered_and_reused_seq_is_fresh() {
    let src = r#"
export default class T extends LoopingBot {
    onStart() {
        globalThis.__chat = [];
        this.on('chat.message', (e) => globalThis.__chat.push(e.text));
    }
    loop() {}
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let lines = [script::native::snapshot_source::ChatLineInput {
        seq: 7,
        text: "retained",
        type_: 0,
        username: None,
    }];
    let mut snap = base_snapshot();
    snap.ingame = false;
    snap.chat_lines = &lines;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1");
    assert_eq!(iso.probe("__chat.length").unwrap(), 0);

    snap.ingame = true;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let _ = iso.probe("1");
    assert_eq!(
        iso.probe("__chat").unwrap(),
        serde_json::json!(["retained"])
    );
    iso.join();
}

// (5e) A throwing tick is logged, not fatal.
#[test]
fn isolate_logs_tick_errors() {
    let src = script_js::native_fixture("export function tick(api) { throw new Error('boom') }");
    let iso = LoadIsolate::spawn(src, LoadShape::NativeTick, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_n"); // round-trip: the tick finished first
    let logs = iso.drain_logs();
    assert!(
        logs.iter().any(|l| l.contains("boom")),
        "error surfaced: {logs:?}"
    );
    iso.on_game_tick(2); // still alive
    iso.join();
}

// (5f) A runaway tick is interrupted by the budget terminate (armed, never
// cancelled from the host), and the isolate stays usable afterwards.
#[test]
fn slow_tick_is_interrupted_and_isolate_survives() {
    // The first tick publishes a start handshake. The runaway body records
    // entry before spinning forever, so scheduler order cannot make the
    // post-interrupt probe ambiguous.
    let src = script_js::native_fixture(
        "export function tick(api) { \
        if (!globalThis.__started) { globalThis.__started = true; return; } \
        globalThis.__entered = (globalThis.__entered|0) + 1; \
        globalThis.__rs_n = (globalThis.__rs_n||0)+1; \
        if (globalThis.__entered === 1) { for(;;){} } \
    }",
    );
    let iso = spawn_ready(src, LoadShape::NativeTick, vec![]);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("globalThis.__started").unwrap(),
        true,
        "first tick must publish the slow-tick start handshake"
    );
    let mut logs = Vec::new();
    iso.resume();
    iso.on_game_tick(2);
    let trigger_at = Instant::now() + Duration::from_millis(60);
    while Instant::now() < trigger_at {
        std::thread::yield_now();
    }
    iso.pause();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        logs.extend(iso.drain_logs());
        if logs.iter().any(|line| line.contains("slow tick")) {
            break;
        }
        std::thread::yield_now();
    }
    assert!(
        logs.iter().any(|line| line.contains("slow tick")),
        "the slow tick must be interrupted after its entry: {logs:?}"
    );
    iso.resume();
    assert_eq!(
        iso.probe("__entered").unwrap(),
        1,
        "the proving tick entered exactly once before interruption"
    );
    iso.on_game_tick(3);
    let n = iso
        .probe("__rs_n")
        .expect("isolate must stay usable after an interrupted tick")
        .as_i64()
        .unwrap_or(0);
    assert_eq!(
        n, 2,
        "the post-interrupt tick runs exactly once after the proving attempt: n={n}"
    );
    iso.join();
}

// A disconnect removes `in_flight` and no further PLAYER_INFO ticks arrive.
// The connection boundary must therefore carry the active execution's
// original runaway horizon instead of relying on a later dispatch watchdog.
#[test]
fn session_reset_keeps_the_active_runaway_deadline() {
    let iso = spawn_ready(
        script_js::native_fixture(
            "export function tick() {
            if (!globalThis.__started) {
                globalThis.__started = true;
                return;
            }
            globalThis.__entered = true;
            for (;;) {}
        }",
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__started").unwrap(), true);
    iso.on_game_tick(2);
    let entry_deadline = Instant::now() + Duration::from_secs(2);
    while !iso.execution_active() {
        assert!(
            Instant::now() < entry_deadline,
            "runaway tick never entered execution"
        );
        thread::yield_now();
    }
    thread::sleep(Duration::from_millis(20));

    let reset_at = Instant::now();
    iso.reset_session_work(None);
    let deadline = reset_at + Duration::from_secs(2);
    while iso.execution_active() && Instant::now() < deadline {
        thread::yield_now();
    }
    if iso.execution_active() {
        iso.join();
        panic!("session reset dropped the active execution's runaway deadline");
    }
    assert!(
        reset_at.elapsed() < Duration::from_secs(2),
        "session-reset deadline exceeded its generous test guard"
    );
    assert_eq!(
        iso.probe("__entered").unwrap(),
        true,
        "the reset cut the runaway that was active at the boundary"
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|line| line.contains("session-reset deadline")),
        "{logs:?}"
    );
    iso.join();
}

/// The first tick's JS runs past the budget, spinning `ms` milliseconds.
fn slow_first_tick(ms: u32) -> String {
    script_js::native_fixture(&format!(
        "export function tick(api) {{ globalThis.__rs_n = (globalThis.__rs_n||0)+1; \
         if (globalThis.__rs_n === 1) {{ const t = Date.now(); while (Date.now() - t < {ms}) {{}} }} }}"
    ))
}

// M12: the host posts a Snapshot before every Tick, so the stale-skip after
// a slow tick must drain past the snapshots — applying each one in order —
// and skip every queued tick, not stop at the first non-Tick command.
#[test]
fn slow_tick_skips_queued_ticks_past_their_snapshots() {
    let iso = spawn_ready(slow_first_tick(700), LoadShape::NativeTick, vec![]);
    let mut snap = base_snapshot();
    snap.tick = 1;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    for tick in 2..=3 {
        snap.tick = tick;
        post_snapshot_input(&iso, &snap);
        iso.enqueue_tick_without_watchdog_for_test(tick);
    }
    assert_eq!(
        iso.probe("__rs_n").unwrap(),
        1,
        "ticks 2 and 3 were queued behind the slow tick: both are stale"
    );
    assert_eq!(
        iso.probe("__rs2b0t_host.snapshot.tick").unwrap(),
        3,
        "every queued snapshot still applies"
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter().any(|l| l == "skipped stale ticks -> 3"),
        "{logs:?}"
    );
    snap.tick = 4;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(4);
    assert_eq!(iso.probe("__rs_n").unwrap(), 2, "the next fresh tick runs");
    iso.join();
}

#[test]
fn slow_tick_diagnostics_keep_the_executed_tick_identity() {
    let source = script_js::native_fixture(
        r#"
export function tick() {
    globalThis.__runs = (globalThis.__runs || 0) + 1;
    if (globalThis.__runs === 1) {
        const started = Date.now();
        while (Date.now() - started < 700) {}
        throw new Error('slow-one');
    }
}
"#,
    );
    let iso = spawn_ready(source, LoadShape::NativeTick, vec![]);
    let mut snapshot = base_snapshot();
    snapshot.tick = 1;
    post_snapshot_input(&iso, &snapshot);
    iso.on_game_tick(1);
    for tick in 2..=3 {
        snapshot.tick = tick;
        post_snapshot_input(&iso, &snapshot);
        iso.enqueue_tick_without_watchdog_for_test(tick);
    }
    assert_eq!(
        iso.probe("globalThis.__runs").unwrap(),
        1,
        "queued ticks 2 and 3 are stale"
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|line| line.starts_with("tick 1:") && line.contains("slow-one")),
        "the error belongs to the tick that actually ran: {logs:?}"
    );
    assert!(
        logs.iter()
            .all(|line| !(line.starts_with("tick 3:") && line.contains("slow-one"))),
        "the newest skipped tick must not steal tick 1's diagnostic: {logs:?}"
    );
    assert_eq!(
        iso.pending_tick_error_count(),
        0,
        "the executed tick's completion must consume its diagnostic key"
    );
    snapshot.tick = 4;
    post_snapshot_input(&iso, &snapshot);
    iso.on_game_tick(4);
    assert_eq!(iso.probe("globalThis.__runs").unwrap(), 2);
    assert!(
        iso.drain_logs()
            .iter()
            .all(|line| !line.contains("slow-one")),
        "the completed diagnostic must not leak into a later tick"
    );
    iso.join();
}

// M12: a thread that consumes nothing leaves the channel bounded — posts are
// refused past the cap — and posts are accepted again once it drains.
#[test]
fn wedged_isolate_refuses_posts_past_the_backlog_cap() {
    let iso = spawn_ready(slow_first_tick(400), LoadShape::NativeTick, vec![]);
    iso.on_game_tick(1);
    // Tick 1 is first in the FIFO, so it blocks consumption of every
    // snapshot queued immediately behind it while its JS is spinning.
    let bytes = script_js::wire::encode_snapshot(&base_snapshot());
    let accepted = (0..200)
        .filter(|_| iso.post_snapshot(bytes.clone()))
        .count();
    assert!(
        (1..200).contains(&accepted),
        "the backlog is bounded while the thread is busy: {accepted} accepted"
    );
    // The round trip waits for the thread to drain every queued command.
    assert_eq!(iso.probe("__rs_n").unwrap(), 1);
    assert!(
        iso.post_snapshot(bytes),
        "a drained isolate accepts posts again"
    );
    iso.join();
}

// M12: a tick whose snapshot the wedged isolate refused is refused with it,
// even once the backlog has drained, and leaves no tick in flight for the
// watchdog to fire on.
#[test]
fn tick_after_a_refused_snapshot_is_refused_and_not_left_in_flight() {
    let iso = spawn_ready(slow_first_tick(300), LoadShape::NativeTick, vec![]);
    iso.on_game_tick(1);
    // Tick 1 precedes the flood in the FIFO and cannot drain it while spinning.
    let bytes = script_js::wire::encode_snapshot(&base_snapshot());
    assert!(
        (0..200).any(|_| !iso.post_snapshot(bytes.clone())),
        "the busy isolate refuses a post"
    );
    // The round trip waits for the thread to drain every queued command.
    assert_eq!(iso.probe("__rs_n").unwrap(), 1);
    let _ = iso.drain_logs();
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("__rs_n").unwrap(),
        1,
        "the tick paired with the refused snapshot never ran"
    );
    // A refused tick left in flight would now be past the budget.
    thread::sleep(Duration::from_millis(650));
    assert!(iso.post_snapshot(bytes));
    iso.on_game_tick(3);
    assert_eq!(iso.probe("__rs_n").unwrap(), 2, "the next paired tick runs");
    let logs = iso.drain_logs();
    assert!(
        !logs.iter().any(|l| l.contains("interrupted")),
        "no refused tick was in flight: {logs:?}"
    );
    iso.join();
}

// M12: the stale window ends at an operator command; a tick queued after it
// is a fresh dispatch and runs. (Pause/Resume: see
// `slow_tick_is_interrupted_and_isolate_survives`.)
#[test]
fn stale_window_ends_at_operator_commands() {
    type Closer = fn(&LoadIsolate);
    let closers: [(&str, Closer); 3] = [
        ("paint click", |iso| iso.paint_click("b")),
        ("paint select", |iso| iso.paint_select("k", "v")),
        ("recovery anchor", |iso| iso.request_recovery_anchor()),
    ];
    for (name, close) in closers {
        let iso = spawn_ready(slow_first_tick(700), LoadShape::NativeTick, vec![]);
        let mut snap = base_snapshot();
        iso.on_game_tick(1);
        snap.tick = 2;
        assert!(iso.post_snapshot(script_js::wire::encode_snapshot(&snap)));
        iso.enqueue_tick_without_watchdog_for_test(2);
        close(&iso);
        snap.tick = 3;
        assert!(iso.post_snapshot(script_js::wire::encode_snapshot(&snap)));
        iso.enqueue_tick_without_watchdog_for_test(3);
        assert_eq!(
            iso.probe("__rs_n").unwrap(),
            2,
            "{name}: tick 2 is stale, tick 3 came after the {name} and runs"
        );
        iso.join();
    }
}

// N1: onPaint's continuations and rejections run and log in the tick that
// painted, as the per-field evals' event-loop pass ran them.
#[test]
fn on_paint_microtasks_and_rejections_land_in_their_tick() {
    let src = r#"
export default class T extends LoopingBot {
    loop() {}
    onPaint() {
        const h = globalThis.__rs2b0t_host;
        Promise.resolve().then(() => (h.log ||= []).push('continued'));
        Promise.reject(new Error('late paint'));
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("1");
    let logs = iso.drain_logs();
    assert!(logs.iter().any(|l| l == "continued"), "{logs:?}");
    assert!(
        logs.iter()
            .any(|l| l.starts_with("tick 1: ") && l.contains("late paint")),
        "{logs:?}"
    );
    iso.join();
}

// M7: accepted malformed rows are logged under their tick; primitives that
// the V8 append gate refuses never reach this decoder. Valid siblings and the
// tick's wait facts still reach the host.
#[test]
fn malformed_interact_rows_are_logged_not_dropped_silently() {
    let src = script_js::native_fixture(
        "export function tick(api) { const h = globalThis.__rs2b0t_host; \
               h.waitEnqueues = 1; \
               (h.interact ||= []).push({ op: 'no-such-op' }, 42, new Uint8Array(2), \
               { op: new Uint8Array(1) }, 10n, { op: 'mouse', down: true, x: 1, y: 2 }); }",
    );
    let iso = LoadIsolate::spawn(src, LoadShape::NativeTick, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("1");
    assert!(
        matches!(
            iso.drain_interacts().as_slice(),
            [script::interact::InteractReq::Mouse { down: true, .. }]
        ),
        "the valid sibling is forwarded"
    );
    assert_eq!(
        iso.drain_lifecycle(),
        vec![
            script::interact::InteractReq::LoopSettled,
            script::interact::InteractReq::WaitEnqueued,
        ],
        "the wait facts survive"
    );
    let logs = iso.drain_logs();
    assert_eq!(
        logs,
        [
            "tick 1: dropped malformed interact row: op \"no-such-op\"",
            "tick 1: dropped malformed interact row: an object without a string op",
            "tick 1: dropped malformed interact row: an object without a string op",
        ]
    );
    iso.join();
}

// (5g) A tight `while(true){}` tick cannot hang Stop: `join` is bounded
// and returns even if the interrupt were somehow not delivered.
#[test]
fn join_bounds_a_runaway_tick() {
    let iso = spawn_ready(
        script_js::native_fixture(
            "export function tick(api) { \
            if (!globalThis.__started) { globalThis.__started = true; return; } \
            if (!globalThis.__entered) { globalThis.__entered = true; while(true){} } \
        }",
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("globalThis.__started").unwrap(),
        true,
        "first tick must publish the runaway start handshake"
    );
    iso.on_game_tick(2);
    let trigger_at = Instant::now() + Duration::from_millis(60);
    while Instant::now() < trigger_at {
        std::thread::yield_now();
    }
    iso.pause();
    iso.probe("true")
        .expect("Pause must settle the runaway tick before Resume");
    iso.resume();
    iso.on_game_tick(3);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut logs = Vec::new();
    while Instant::now() < deadline {
        logs.extend(iso.drain_logs());
        if logs.iter().any(|line| line.contains("slow tick")) {
            break;
        }
        std::thread::yield_now();
    }
    assert!(
        logs.iter().any(|line| line.contains("slow tick")),
        "runaway tick must enter and be interrupted before joining: {logs:?}"
    );
    assert_eq!(
        iso.probe("globalThis.__entered").unwrap(),
        true,
        "the interrupted tick must have entered before joining"
    );
    let (done_tx, done_rx) = mpsc::channel();
    let joiner = thread::spawn(move || {
        iso.join();
        done_tx.send(()).unwrap();
    });
    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("runaway join exceeded the generous hang guard");
    joiner.join().unwrap();
}

// SlotScript spawns the isolate from a typed surface start. `stop` joins
// the thread. Dispatch goes through the normal `on_game_tick` pump path.
#[test]
fn slot_start_load_ticks_and_stop_joins() {
    let mut slot = SlotScript::new();
    start_js_surface(&mut slot, NATIVE_TICK, LoadShape::NativeTick)
        .expect("typed surface start spawns the isolate");
    wait_slot_state(&mut slot, script::RunState::Running);

    let mut driver = NullDriver::default();
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut driver,
        tick: 7,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: script::CompiledTick::default(),
    });
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut driver,
        tick: 8,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: script::CompiledTick::default(),
    });

    slot.pause();
    assert_eq!(slot.state(), script::RunState::Paused);
    slot.resume();
    assert_eq!(slot.state(), script::RunState::Running);

    slot.stop();
    wait_slot_state(&mut slot, script::RunState::Idle);
}

// (6b) Start helper refuses while a script is already active.
#[test]
fn slot_start_load_refuses_while_active() {
    let mut slot = SlotScript::new();
    start_js_surface(&mut slot, NATIVE_TICK, LoadShape::NativeTick).unwrap();
    let err = start_js_surface(&mut slot, NATIVE_TICK, LoadShape::NativeTick)
        .expect_err("already active")
        .to_string();
    assert!(err.contains("active"), "{err}");
    slot.stop();
    wait_slot_state(&mut slot, script::RunState::Idle);
    assert!(start_js_surface(&mut slot, NATIVE_TICK, LoadShape::NativeTick).is_ok());
    slot.stop();
    wait_slot_state(&mut slot, script::RunState::Idle);
}

// (6c) Compiled and Load are XOR: start_compiled is refused while a load
// isolate runs, and vice versa.
#[test]
fn slot_load_and_compiled_are_xor() {
    struct Noop;
    impl script::native::Script for Noop {
        fn tick(
            &mut self,
            _ctx: &mut script::native::NativeTick<'_>,
        ) -> Result<script::native::ScriptFlow, script::native::ScriptFailure> {
            Ok(script::native::ScriptFlow::Continue)
        }
    }
    let mut slot = SlotScript::new();
    start_js_surface(&mut slot, NATIVE_TICK, LoadShape::NativeTick).unwrap();
    assert!(slot.start_test_script(Box::new(Noop), None).is_err());
    slot.stop();
    wait_slot_state(&mut slot, script::RunState::Idle);

    if !api::test_support::game_data_available() {
        return;
    }
    slot.start_test_script(Box::new(Noop), None).unwrap();
    assert!(start_js_surface(&mut slot, NATIVE_TICK, LoadShape::NativeTick).is_err());
    slot.stop();
}

// (7) The spawn path is a channel/thread handle, not an in-memory runtime:
// `spawn` returns immediately with a handle, and a fresh spawn does not
// share state with a previous one (already covered above; here we pin the
// channel shape of the public API).
#[test]
fn isolate_spawn_returns_immediately_with_handle() {
    let (tx, rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let t = std::thread::spawn(move || {
        let iso =
            LoadIsolate::spawn(NATIVE_TICK.to_string(), LoadShape::NativeTick, vec![]).unwrap();
        tx.send(()).unwrap();
        let _ = done_rx.recv();
        iso.join();
    });
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("spawn returns a handle quickly");
    done_tx.send(()).unwrap();
    t.join().unwrap();
}

// WalkTo stays reserved no matter what the source looks like.
#[test]
fn slot_start_load_reserved_name_via_compiled_ids_is_checked_at_load() {
    let dir = scratch("reserved_at_load");
    let path = write_file(&dir, "WalkTo.js", NATIVE_TICK);
    let mut lib = test_library(&dir);
    assert!(lib.load(&path).is_err());
    assert!(CompiledId("WalkTo").0 == "WalkTo");
}

// (8) The catalog shape loads: a TS file with a typed default-export
// `LoopingBot` subclass is `CompatClass`, transpiles at Load (types gone)
// and validates in the throwaway compile Runtime.
#[test]
fn js_library_loads_compat_class_ts() {
    let dir = scratch("compat_class");
    let path = write_file(&dir, "Burier.ts", CLASS_TS_FIXTURE);
    let mut lib = test_library(&dir);

    let card = lib.load(&path).expect("compat class TS loads");
    assert_eq!(card.checked.shape(), LoadShape::CompatClass);
    assert_eq!(card.name, "Burier");
    assert_eq!(lib.cards().len(), 1);
}

// (8b) `transpile_ts` strips TS-only syntax so V8 can parse the output.
#[test]
fn transpile_ts_strips_types_and_v8_can_parse_it() {
    let js = script_js::transpile_ts(
        "export default class X extends LoopingBot { private n: number = 0 }",
    )
    .expect("transpiles");
    assert!(!js.contains(": number"), "type annotation gone: {js}");
    assert!(!js.contains("private"), "private marker gone: {js}");
}

// (8c) The catalog shape spawns: the isolate instantiated the default
// export and `loop()` runs on ticks (the instance is probed back).
#[test]
fn isolate_spawn_compat_class_ticks_and_joins() {
    let js = script_js::transpile_ts(CLASS_TS_FIXTURE).expect("transpile class fixture");
    let iso =
        LoadIsolate::spawn(js, LoadShape::CompatClass, vec![]).expect("spawn compat class isolate");
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let n = iso.probe("__rs_bot.n").expect("instance readable");
    assert_eq!(n, 2, "two ticks reached the class loop");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("error")),
        "class loop ran clean: {logs:?}"
    );
    iso.join();
}

// Task 3 — import remap: the relative `../../api/...` imports resolve to
// our Game module (not the rs2b0t tree); ticks run clean, and
// `Game.teleport` throws `not impl` (logged, never fatal).
#[test]
fn isolate_remaps_api_imports_to_our_game_and_teleport_throws() {
    let src = "import { Game } from '../../api/game/Game.js'; export default class T extends LoopingBot { loop() { Game.ingame(); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("remapped import loads");
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let _ = iso.probe("__rs_bot"); // round-trip: both ticks finished first
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("error")),
        "remapped ticks ran clean: {logs:?}"
    );
    iso.join();

    // Game.teleport is a real member whose promise rejects at runtime. An
    // un-awaited call's rejection is unhandled; it must still be logged
    // under the tick, not dropped with the event-loop drain.
    let src = "import { Game } from '../../api/game/Game.js'; export default class T extends LoopingBot { loop() { Game.teleport('Lumbridge'); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("teleport bot loads");
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().any(|l| l.starts_with("tick 1: ")
            && l.contains("not impl")
            && l.contains("Game.teleport")),
        "teleport not impl is logged on tick 1: {logs:?}"
    );
    iso.join();
}

// `Game.teleport` is one Rust machine start plus one await: Rust presses
// the if-button into the tick batch at the caller's queue position, a newer
// cast supersedes the one in flight (its await settles `false`), and the
// arrival the scene observes settles the newer one `true`.
#[test]
fn game_teleport_is_a_rust_machine_and_a_new_cast_supersedes_the_old() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
import { queue } from '../../shim/_kernel.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        queue({ op: 'if-button', component_id: 7 });
        const first = Game.teleport('Varrock');
        const second = Game.teleport('Falador');
        globalThis.__first = await first;
        globalThis.__second = await second;
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let data = api::game_data::for_revision(client::io::ClientRevision::R274).unwrap();
    let iso =
        LoadIsolate::spawn_with_game_data(src.to_string(), LoadShape::CompatClass, vec![], data)
            .unwrap();
    let magic = |xp| script::native::snapshot_source::StatInput {
        index: 6,
        name: "magic",
        xp,
        base: 50,
        effective: 50,
    };
    let button = |id| script::interact::InteractReq::IfButton { component_id: id };
    let start_stats = [magic(1000)];
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    snap.stats = &start_stats;
    // The pack pays both spells' runes: a cast the shared spell core proves unmet
    // answers false before any click.
    let rune = |name, count, id| script::native::snapshot_source::ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot: 0,
    };
    let packed = [
        rune("Law rune", 10, 563),
        rune("Air rune", 30, 556),
        rune("Fire rune", 10, 554),
        rune("Water rune", 10, 555),
    ];
    snap.inv = &packed;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("true");
    assert_eq!(
        iso.drain_interacts(),
        vec![button(7), button(1164), button(1170)]
    );
    assert_eq!(
        iso.probe("globalThis.__first").unwrap(),
        false,
        "the superseded cast settles in the tick it was superseded"
    );
    assert_eq!(
        iso.probe("globalThis.__second ?? null").unwrap(),
        serde_json::Value::Null
    );

    let landed = [magic(1480)];
    snap.tick = 2;
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 2965,
        z: 3379,
        level: 0,
    });
    snap.stats = &landed;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let _ = iso.probe("true");
    assert_eq!(iso.probe("globalThis.__first").unwrap(), false);
    assert_eq!(iso.probe("globalThis.__second").unwrap(), true);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

// Task 3 — the `@rs2b0t/api` bare specifier remaps to the same shim.
#[test]
fn isolate_rs2b0t_api_bare_import_resolves_to_our_shim() {
    let src = "import { Game } from '@rs2b0t/api'; export default class T extends LoopingBot { loop() { Game.ingame(); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("bare @rs2b0t/api import loads");
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("error")),
        "bare @rs2b0t/api ticks ran clean: {logs:?}"
    );
    iso.join();
}

// Task 3 — Paint.begin(title/row/gap/end) records a ScriptPaint on the
// host handle (no canvas); unused widget methods still throw `not impl`.
#[test]
fn isolate_paint_begin_records_script_paint() {
    let src = r#"
import { Paint } from '../../paint/Paint.js';
export default class T extends LoopingBot {
    loop() {
        const p = Paint.begin(null, { accent: '#f3e6a2' });
        p.title('BoneBurier — digging');
        p.row('Runtime: 1.2m', 'Buried: 3');
        p.gap();
        p.end();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("paint bot loads");
    iso.on_game_tick(1);
    let value = iso
        .probe("__rs2b0t_host.paint")
        .expect("paint record readable");
    let paint: script::paint::ScriptPaint =
        serde_json::from_value(value).expect("decodes as ScriptPaint");
    assert_eq!(paint.title.as_deref(), Some("BoneBurier — digging"));
    assert_eq!(paint.accent.as_deref(), Some("#f3e6a2"));
    assert_eq!(paint.lines, vec!["Runtime: 1.2m | Buried: 3", ""]);
    iso.join();
}

// Task 13 — the host-side paint accessor returns the forwarded frame
// without a probe round-trip (the isolate thread sends it after the tick).
#[test]
fn isolate_paint_accessor_returns_the_recorded_frame() {
    let src = r#"
import { Paint } from '../../paint/Paint.js';
export default class T extends LoopingBot {
    loop() {
        const p = Paint.begin(null, { accent: '#f3e6a2' });
        p.title('BoneBurier — digging');
        p.row('Runtime: 1.2m', 'Buried: 3');
        p.end();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("paint bot loads");
    iso.on_game_tick(1);
    // The probe round-trips after the tick, so the forwarded Paint
    // message is in the channel by the time it returns.
    let _ = iso.probe("0");
    let paint = iso.paint().expect("paint forwarded");
    assert_eq!(paint.title.as_deref(), Some("BoneBurier — digging"));
    assert_eq!(paint.accent.as_deref(), Some("#f3e6a2"));
    assert_eq!(paint.lines, vec!["Runtime: 1.2m | Buried: 3"]);
    iso.join();
}

#[test]
fn isolate_onpaint_throw_paints_the_not_impl() {
    let src = r#"
import { notImpl } from '../../shim/_kernel.js';
export default class T extends LoopingBot {
    onPaint() {
        throw notImpl('Date.now@' + globalThis.__rs2b0t_host.tick);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("paint-throw bot loads");
    iso.on_game_tick(1);
    let _ = iso.probe("0");
    let paint = iso
        .paint()
        .expect("onPaint throw must still forward a paint frame");
    assert_eq!(paint.title.as_deref(), Some("onPaint"));
    assert!(
        paint.lines.iter().any(|l| l.contains("not impl: Date.now")),
        "overlay must name the missing verb, got {paint:?}"
    );
    // The throw is logged under the tick whose onPaint threw — held
    // ticks included — not the next one.
    assert_eq!(iso.drain_logs(), vec!["tick 1: not impl: Date.now@1"]);
    let mut snap = ready_snapshot();
    snap.hold = true;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let _ = iso.probe("0");
    assert_eq!(iso.drain_logs(), vec!["tick 2: not impl: Date.now@2"]);
    iso.join();
}

#[test]
fn isolate_onpaint_without_end_still_forwards_a_frame() {
    let src = r#"
export default class T extends LoopingBot {
    onPaint() {}
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("empty onPaint loads");
    iso.on_game_tick(1);
    let _ = iso.probe("0");
    let paint = iso
        .paint()
        .expect("empty onPaint must still forward a frame");
    assert_eq!(paint.title.as_deref(), Some("onPaint"));
    assert!(
        paint
            .lines
            .iter()
            .any(|l| l.contains("Paint.end") || l.contains("no frame")),
        "must say end was skipped, got {paint:?}"
    );
    iso.join();
}

// rs2b0t `ScriptRunner.paintBot` (`runtime/ScriptRunner.ts:141-151`): a
// compat card's onPaint runs only once onStart has completed and the
// scene is loaded — in game, scene state 2, a tile, and every used stat
// posted. The live pre-stats-load state (every level 0) and a parked
// onStart forward an empty frame and never call onPaint; once both
// clear, onPaint runs once per tick.
#[test]
fn compat_onpaint_waits_for_on_start_and_loaded_stats() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { Paint } from '../../paint/Paint.js';
import { Skills } from '../../api/skills/Skills.js';
export default class T extends LoopingBot {
    async onStart() {
        await Execution.delayUntil(() => globalThis.__go === true, 0);
    }
    onPaint() {
        globalThis.__paints = (globalThis.__paints || 0) + 1;
        const p = Paint.begin();
        p.title('HP ' + Skills.hpFraction());
        p.end();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let paints = |iso: &LoadIsolate| iso.probe("globalThis.__paints || 0").unwrap();
    // An empty frame (the host stamps its own generation on receipt).
    let blank = |iso: &LoadIsolate| {
        iso.paint().is_some_and(|p| {
            script::paint::ScriptPaint {
                generation: 0,
                ..(*p).clone()
            } == script::paint::ScriptPaint::default()
        })
    };

    // Loaded scene, onStart parked: no paint.
    let mut snap = ready_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(paints(&iso), 0, "no onPaint while onStart is pending");
    assert!(blank(&iso), "an empty frame is forwarded");

    // onStart completes, but the scene is the live pre-stats-load state.
    let loading: Vec<_> = common::FRESH_STATS
        .iter()
        .map(|row| script::native::snapshot_source::StatInput {
            xp: 0,
            base: 0,
            effective: 0,
            ..*row
        })
        .collect();
    snap.stats = &loading;
    for n in 2..=3 {
        snap.tick = n;
        post_snapshot_input(&iso, &snap);
        iso.probe("globalThis.__go = true").unwrap();
        iso.on_game_tick(n);
        assert_eq!(paints(&iso), 0, "no onPaint before stats load (tick {n})");
    }
    assert!(blank(&iso), "still an empty frame");
    assert!(
        iso.drain_logs().is_empty(),
        "no Skills.hpFraction not-impl before the gate"
    );

    // Stats arrive: onPaint runs once per tick.
    snap.stats = &common::FRESH_STATS;
    for n in 4..=5 {
        snap.tick = n;
        post_snapshot_input(&iso, &snap);
        iso.on_game_tick(n);
        assert_eq!(paints(&iso), n - 3);
    }
    let _ = iso.probe("0");
    assert_eq!(iso.paint().unwrap().title.as_deref(), Some("HP 1"));
    assert!(iso.drain_logs().is_empty());
    iso.join();
}

// Task 3 — reader.worldTile / inventorySize and actions.closeModal are
// thin stubs (no snapshot this tag: null / 0 / false); missing members
// throw `not impl`.
#[test]
fn isolate_reader_and_actions_expose_thin_stubs_and_throw_on_missing() {
    let src = r#"
import { reader, actions } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            tile: reader.worldTile(),
            inv: reader.inventorySize(),
            closed: actions.closeModal(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").expect("stub reads back");
    assert_eq!(value["tile"], serde_json::Value::Null, "no snapshot tile");
    assert_eq!(value["inv"], 0, "no snapshot inventory");
    assert_eq!(value["closed"], false, "no open modal");
    iso.join();

    let src = "import { reader } from '../../adapter/ClientAdapter.js'; export default class T extends LoopingBot { loop() { reader.bankOpen(); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("not impl") && l.contains("reader.bankOpen")),
        "missing reader member throws: {logs:?}"
    );
    iso.join();
}

#[test]
fn isolate_reader_exposes_posted_server_tile_and_self_slot() {
    let src = r#"
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            tile: reader.serverTile(),
            world: reader.worldTile(),
            slot: reader.selfSlot(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3508,
        z: 9493,
        level: 0,
    });
    snap.self_slot = 17;
    let facts = client_adapter_facts(
        Some(script::native::snapshot_source::TileInput {
            x: 3111,
            z: 3222,
            level: 1,
        }),
        -1,
        -1,
        &[],
    );
    post_snapshot_with_client_adapter(&iso, &snap, facts);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        serde_json::json!({
            "tile": { "x": 3111, "z": 3222, "level": 1 },
            "world": { "x": 3508, "z": 9493, "level": 0 },
            "slot": 17,
        })
    );
    iso.join();
}

#[test]
fn isolate_reader_locs_exposes_nested_tiles_and_preserves_flat_fields() {
    let src = r#"
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        const locs = reader.locs();
        globalThis.__probe = {
            occupied: locs.map((loc) => `${loc.tile.x},${loc.tile.z}`),
            flat: locs.map((loc) => [loc.x, loc.z, loc.level]),
            count: locs.length,
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Use".to_string()];
    let first_locs = [script::native::snapshot_source::SceneEntityInput {
        index: 4,
        id: 2783,
        name: Some("Fire"),
        x: 3236,
        z: 3420,
        level: 0,
        distance: 2,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let mut snap = base_snapshot();
    snap.locs = &first_locs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        serde_json::json!({
            "occupied": ["3236,3420"],
            "flat": [[3236, 3420, 0]],
            "count": 1,
        })
    );

    snap.tick = 2;
    snap.locs = &[];
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        serde_json::json!({"occupied": [], "flat": [], "count": 0})
    );
    iso.join();
}

// Task 3 — ScriptRunner.stop stops the isolate: the stop flag breaks the
// tick loop on the isolate thread (like IsolateCmd::Stop), the Runtime is
// dropped, and the host sees a dead isolate.
#[test]
fn isolate_script_runner_stop_stops_the_isolate() {
    let src = r#"
import { ScriptRunner } from '../../runtime/ScriptRunner.js';
export default class T extends LoopingBot {
    loop() {
        if (!globalThis.__started) {
            globalThis.__started = true;
            return;
        }
        globalThis.__rs_n = (globalThis.__rs_n || 0) + 1;
        ScriptRunner.stop('done');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("globalThis.__started").unwrap(),
        true,
        "first tick must publish the stop fixture handshake"
    );
    iso.on_game_tick(2);
    let deadline = Instant::now() + Duration::from_secs(5);
    while iso.script_stop_receipt().is_none() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(
        iso.script_stop_receipt().map(|receipt| receipt.reason),
        Some("done".to_string()),
        "stop receipt must arrive before joining"
    );
    let stopped_deadline = Instant::now() + Duration::from_secs(5);
    let mut logs = Vec::new();
    while !iso.stopped() && Instant::now() < stopped_deadline {
        logs.extend(iso.drain_logs());
        std::thread::yield_now();
    }
    assert!(
        iso.stopped(),
        "ScriptRunner.stop must end the isolate before joining"
    );
    assert!(
        iso.probe("1 + 1").is_err(),
        "a stopped isolate must not answer probes while its handle is held"
    );
    logs.extend(iso.drain_logs());
    let (done_tx, done_rx) = mpsc::channel();
    iso.join_detached(done_tx);
    logs.extend(
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("ScriptRunner.stop join exceeded the generous hang guard")
            .logs,
    );
    assert!(
        logs.iter().any(|l| l.contains("script requested stop")),
        "the stop hook must be logged: {logs:?}"
    );
    assert!(
        logs.iter().all(|l| !l.contains("slow tick")),
        "a stopped isolate has no slow ticks: {logs:?}"
    );
}

// Task 3 — TaskBot.loop runs the first task whose validate() passes (the
// rs2b0t priority order), via onStart's this.add(...).
#[test]
fn isolate_task_bot_loop_runs_first_passing_validate() {
    let src = r#"
import { TaskBot } from '../../api/bot/Bot.js';
export default class T extends TaskBot {
    onStart() {
        this.runs = [];
        this.add(
            { validate: () => false, execute: () => this.runs.push('first') },
            { validate: () => true, execute: () => this.runs.push('second') },
        );
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let runs = iso.probe("__rs_bot.runs").expect("task runs readable");
    assert_eq!(
        runs,
        serde_json::json!(["second", "second"]),
        "only the passing task executes, once per tick"
    );
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("error")),
        "task loop ran clean: {logs:?}"
    );
    iso.join();
}

// A published bank-open snapshot completes its compat Rust machine without
// advancing the observed tick or replaying lifecycle work.
#[test]
fn snapshot_wake_settles_bank_open_machine_without_advancing_tick() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
import { BotHost } from '../../runtime/BotHost.js';
import { Execution } from '../../api/execution/Execution.js';
import { Game } from '../../api/game/Game.js';
BotHost.addTickListener(() => {
    globalThis.__listeners = (globalThis.__listeners || 0) + 1;
});
export default class T extends LoopingBot {
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        if (globalThis.__loops !== 1) return;
        Execution.delayTicks(1).then(() => { globalThis.__delayed = Game.tick(); });
        globalThis.__opened = await Bank.openNearest('Bank booth', 'Use-quickly');
        globalThis.__openedAt = Game.tick();
    }
    onPaint() { globalThis.__paints = (globalThis.__paints || 0) + 1; }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let actions = ["Use-quickly".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 2213,
        name: Some("Bank booth"),
        x: 101,
        z: 100,
        level: 0,
        distance: 1,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 10,
        angle: 0,
    }];
    let mut input = ready_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    input.locs = &locs;
    input.nearest_booth = Some(nearest_booth_input(101, 100, 0, "Bank booth"));
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::OpenBooth { id: 2213, .. }
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    assert_eq!(
        slot.probe("globalThis.__opened ?? null").unwrap(),
        serde_json::Value::Null
    );
    let loops = slot.probe("globalThis.__loops").unwrap();
    let paints = slot.probe("globalThis.__paints ?? 0").unwrap();
    let listeners = slot.probe("globalThis.__listeners").unwrap();

    input.run_energy = 1;
    let closed_native = script::native::snapshot_source::NativeFactsInput {
        bank_snapshot_generation: Some(-1),
        side_modal_id: Some(-1),
        ..Default::default()
    };
    slot.snapshot_change(1, &input, &closed_native, &snapshot);
    assert_eq!(
        slot.probe("globalThis.__opened ?? null").unwrap(),
        serde_json::Value::Null
    );

    slot.snapshot_change(1, &input, &closed_native, &snapshot);
    assert_eq!(
        slot.probe("globalThis.__opened ?? null").unwrap(),
        serde_json::Value::Null
    );

    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 1;
    update_native_bank_snapshot(&mut snapshot, &input, 1, 1, SIDE_ROOT, BANK_GAME_COMPONENT);
    slot.snapshot_change(
        1,
        &input,
        &script::native::snapshot_source::NativeFactsInput {
            bank_snapshot_generation: Some(1),
            side_modal_id: Some(SIDE_ROOT),
            ..Default::default()
        },
        &snapshot,
    );

    assert_eq!(
        slot.probe("globalThis.__opened").unwrap(),
        serde_json::json!(true)
    );
    assert_eq!(
        slot.probe("globalThis.__openedAt").unwrap(),
        serde_json::json!(1)
    );
    assert_eq!(
        slot.probe("globalThis.__rs2b0t_host.tick").unwrap(),
        serde_json::json!(1)
    );
    assert_eq!(slot.probe("globalThis.__loops").unwrap(), loops);
    assert_eq!(slot.probe("globalThis.__paints ?? 0").unwrap(), paints);
    assert_eq!(slot.probe("globalThis.__listeners").unwrap(), listeners);
    assert_eq!(
        slot.probe("globalThis.__delayed ?? null").unwrap(),
        serde_json::Value::Null,
        "delayTicks(1) must retain its requested next game tick"
    );

    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__delayed").unwrap(),
        serde_json::json!(2)
    );
    assert_eq!(
        slot.probe("globalThis.__listeners").unwrap(),
        serde_json::json!(2)
    );
    slot.stop();
}

#[test]
fn snapshot_wake_settles_bank_wait_without_advancing_tick_or_loop() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { Game } from '../../api/game/Game.js';
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        if (globalThis.__loops !== 1) return;
        Execution.delayTicks(1).then(() => { globalThis.__delayed = Game.tick(); });
        await Execution.delayUntil(() => Bank.isOpen(), 60000);
        globalThis.__opened = Game.tick();
    }
    onPaint() { globalThis.__paints = (globalThis.__paints || 0) + 1; }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = ready_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__loops").unwrap(),
        serde_json::json!(1)
    );
    let paints = slot.probe("globalThis.__paints ?? 0").unwrap();
    assert_eq!(
        slot.probe("globalThis.__opened ?? null").unwrap(),
        serde_json::Value::Null
    );

    input.bank_open = true;
    input.bank_generation = 1;
    update_native_bank_snapshot(&mut snapshot, &input, 1, -1, -1, BANK_GAME_COMPONENT);
    let native = script::native::snapshot_source::NativeFactsInput {
        bank_snapshot_generation: Some(-1),
        side_modal_id: Some(-1),
        ..Default::default()
    };
    slot.slot.pause();
    slot.snapshot_change(1, &input, &native, &snapshot);
    assert_eq!(
        slot.probe("globalThis.__opened ?? null").unwrap(),
        serde_json::Value::Null
    );
    slot.slot.resume();
    slot.snapshot_change(1, &input, &native, &snapshot);
    assert_eq!(
        slot.probe("globalThis.__opened").unwrap(),
        serde_json::json!(1)
    );
    assert_eq!(
        slot.probe("globalThis.__delayed ?? null").unwrap(),
        serde_json::Value::Null
    );
    assert_eq!(
        slot.probe("globalThis.__loops").unwrap(),
        serde_json::json!(1)
    );
    assert_eq!(slot.probe("globalThis.__paints ?? 0").unwrap(), paints);
    slot.snapshot_change(1, &input, &native, &snapshot);
    assert_eq!(
        slot.probe("globalThis.__loops").unwrap(),
        serde_json::json!(1)
    );

    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__delayed").unwrap(),
        serde_json::json!(2)
    );
    assert_eq!(
        slot.probe("globalThis.__loops").unwrap(),
        serde_json::json!(2)
    );
    slot.stop();
}

// Task 4 — Execution.delayUntil parks the loop: `loop()` awaits a cond on
// `Game.tick()`; posted ticks pump the wait (the isolate does NOT call
// `loop()` again while parked); the third `loop` runs only after the cond
// cleared.
#[test]
fn isolate_execution_delay_until_parks_loop_until_cond() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            globalThis.__rs_ok = null;
            globalThis.__rs_ok = await Execution.delayUntil(() => Game.tick() >= 3, 6000);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(
        loops, 1,
        "parked: loop must not re-enter while the wait is active"
    );
    let ok = iso.probe("__rs_ok").unwrap();
    assert_eq!(ok, serde_json::Value::Null, "delayUntil not settled yet");
    iso.on_game_tick(3); // cond true: the wait clears, loop 1 finishes
    let ok = iso.probe("__rs_ok").unwrap();
    assert_eq!(ok, true, "delayUntil resolved true on the posted tick");
    iso.on_game_tick(4); // not parked any more: the third loop runs
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(loops, 2, "loop re-enters after the park cleared");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("error")),
        "delayUntil ran clean: {logs:?}"
    );
    iso.join();
}

// Task 4 — guardian hold freezes loop() AND the parked cond: ticks posted
// while `__rs2b0t_host.hold` is set neither run loop() nor settle the
// wait; after the hold lifts, the pump resumes and the next loop runs.
#[test]
fn isolate_hold_freezes_loop_and_parked_conds() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            await Execution.delayUntil(() => Game.tick() >= 3, 6000);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__rs_loops").unwrap(), 1, "first loop parked");
    let mut snap = base_snapshot();
    snap.hold = true;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    iso.on_game_tick(3);
    iso.on_game_tick(4);
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(loops, 1, "hold freezes loop: count does not increase");
    snap.hold = false;
    snap.tick = 5;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(5); // cond true now (tick 5 >= 3): loop 1 finishes
    iso.on_game_tick(6); // loop 2 runs
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(loops, 2, "loop resumes after the hold lifts");
    iso.join();
}

// Fix round — Guardian hold from a posted FlatBuffer freezes loop() but
// still calls onPaint. Do NOT poke `__rs2b0t_host.hold`; the blob's
// `hold: true` must mirror onto the host flag and the tick must paint.
#[test]
fn isolate_hold_from_blob_freezes_loop_but_still_paints() {
    let src = r#"
import { Paint } from '../../paint/Paint.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
    }
    onPaint() {
        globalThis.__rs_paints = (globalThis.__rs_paints || 0) + 1;
        const p = Paint.begin();
        p.title('held');
        p.row('status');
        p.end();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__rs_loops").unwrap(), 1, "first loop runs");
    let paints_after_first = iso.probe("__rs_paints").unwrap();
    // One onPaint pass per tick: the isolate thread's paint point.
    assert_eq!(paints_after_first, 1, "onPaint runs once on the first tick");
    // Post hold via the FlatBuffer — never poke `__rs2b0t_host.hold`.
    let mut snap = ready_snapshot();
    snap.hold = true;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    iso.on_game_tick(3);
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(
        loops, 1,
        "posted hold freezes loop: count does not increase"
    );
    let paints = iso.probe("__rs_paints").unwrap();
    assert_eq!(paints, 3, "onPaint runs once on each held tick too");
    let frame = iso.paint().expect("paint forwarded while held");
    assert_eq!(frame.title.as_deref(), Some("held"));
    assert!(frame.lines.iter().any(|l| l == "status"));
    iso.join();
}

// Parked Execution wait: the tick still calls onPaint (once) and
// forwards Paint.begin/end — paint does not wait for loop() to return.
#[test]
fn isolate_parked_wait_still_paints_each_tick() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { Game } from '../../api/game/Game.js';
import { Paint } from '../../paint/Paint.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            await Execution.delayUntil(() => Game.tick() >= 5, 6000);
        }
    }
    onPaint() {
        globalThis.__rs_paints = (globalThis.__rs_paints || 0) + 1;
        const p = Paint.begin();
        p.title('parked');
        p.row('tick');
        p.end();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1); // parks inside loop
    assert_eq!(iso.probe("__rs_loops").unwrap(), 1, "first loop parks");
    assert_eq!(
        iso.probe("__rs_paints").unwrap(),
        1,
        "first tick paints once even when loop parks"
    );
    iso.on_game_tick(2);
    iso.on_game_tick(3);
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(loops, 1, "still parked: loop must not re-enter");
    assert_eq!(
        iso.probe("__rs_paints").unwrap(),
        3,
        "onPaint runs once on each parked tick"
    );
    let frame = iso.paint().expect("paint forwarded while parked");
    assert_eq!(frame.title.as_deref(), Some("parked"));
    assert!(frame.lines.iter().any(|l| l == "tick"));
    iso.join();
}

// M1a: `onPaint` runs once per tick for both v1 compat shapes while `loop`
// is parked on an Execution wait and after it settles. The loop stays
// single-flight until its wait settles.
#[test]
fn onpaint_runs_exactly_once_per_tick_for_v1_shapes() {
    let class = r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        if (globalThis.__loops === 1) await Execution.delayTicks(2);
    }
    onPaint() { globalThis.__paints = (globalThis.__paints || 0) + 1; }
}
"#;
    let define_bot = r#"
import { Execution } from '../../api/execution/Execution.js';
export default defineBot({
    name: 'painter',
    create() {
        return {
            async loop() {
                globalThis.__loops = (globalThis.__loops || 0) + 1;
                if (globalThis.__loops === 1) await Execution.delayTicks(2);
            },
            onPaint() { globalThis.__paints = (globalThis.__paints || 0) + 1; },
        };
    },
});
"#;
    for (shape, src) in [
        (LoadShape::CompatClass, class.to_string()),
        (LoadShape::CompatDefineBot, define_bot.to_string()),
    ] {
        let iso = LoadIsolate::spawn(src, shape, vec![]).unwrap();
        for n in 1..=4 {
            iso.on_game_tick(n);
            assert_eq!(
                iso.probe("__paints").unwrap(),
                n,
                "{shape:?}: one paint pass per tick (tick {n})"
            );
        }
        // Parked on tick 1 (due tick 3), settled in tick 3's drain, so
        // the second entry is tick 4.
        assert_eq!(
            iso.probe("__loops").unwrap(),
            2,
            "{shape:?}: single-flight until the parked wait settles"
        );
        let logs = iso.drain_logs();
        assert!(
            logs.iter().all(|l| !is_throw_shaped_log(l)),
            "{shape:?}: {logs:?}"
        );
        iso.join();
    }
}

// M5: a second Execution wait parked while `loop()` is parked — here a
// BotHost tick listener's un-awaited delay — must not replace the loop's
// wait. The loop's wait settles on its tick and `loop()` runs again on
// the next one; the listener's wait stays parked on its own.
#[test]
fn concurrent_wait_does_not_strand_a_parked_loop() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { BotHost } from '../../runtime/BotHost.js';
export default class T extends LoopingBot {
    onStart() {
        BotHost.addTickListener(() => {
            if (globalThis.__side) return;
            globalThis.__side = 'parked';
            Execution.delay(600000).then(() => { globalThis.__side = 'settled'; });
        });
    }
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        await Execution.delayTicks(1);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__loops").unwrap(), 1, "loop parks until tick 2");
    // Tick 2: the listener parks a second wait, then the loop's wait
    // settles and the loop finishes.
    iso.on_game_tick(2);
    assert_eq!(iso.probe("__side").unwrap(), "parked");
    iso.on_game_tick(3);
    assert_eq!(
        iso.probe("__loops").unwrap(),
        2,
        "the loop is not stranded by the listener's wait"
    );
    iso.on_game_tick(4);
    iso.on_game_tick(5);
    assert_eq!(iso.probe("__loops").unwrap(), 3);
    assert_eq!(
        iso.probe("__side").unwrap(),
        "parked",
        "the listener's wait keeps its own due time"
    );
    iso.join();
}

// M5: a listener's own wait settles on its due tick while `loop()` stays
// parked on a later one; neither wait disturbs the other.
#[test]
fn listener_wait_settles_while_the_loop_stays_parked() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { BotHost } from '../../runtime/BotHost.js';
export default class T extends LoopingBot {
    onStart() {
        BotHost.addTickListener(() => {
            if (globalThis.__side) return;
            globalThis.__side = 'parked';
            Execution.delayTicks(1).then(() => {
                globalThis.__side = 'settled@' + globalThis.__rs2b0t_host.tick;
            });
        });
    }
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        await Execution.delayTicks(3);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1); // loop parks until tick 4
    iso.on_game_tick(2); // listener parks until tick 3
    iso.on_game_tick(3);
    assert_eq!(iso.probe("__side").unwrap(), "settled@3");
    assert_eq!(iso.probe("__loops").unwrap(), 1, "loop still parked");
    iso.on_game_tick(4); // loop's wait settles; it finishes this tick
    assert_eq!(iso.probe("__loops").unwrap(), 1);
    iso.on_game_tick(5);
    assert_eq!(
        iso.probe("__loops").unwrap(),
        2,
        "next loop on the next tick"
    );
    iso.join();
}

// M5: two waits parked by one `loop()` (`Promise.all`) both settle, and
// the loop runs again on the tick after the later one.
#[test]
fn two_waits_in_one_loop_both_settle() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        await Promise.all([Execution.delayTicks(1), Execution.delayTicks(2)]);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    for n in 1..=3 {
        iso.on_game_tick(n);
        assert_eq!(iso.probe("__loops").unwrap(), 1, "parked through tick {n}");
    }
    iso.on_game_tick(4);
    assert_eq!(iso.probe("__loops").unwrap(), 2);
    iso.join();
}

// A throwing `loop()` is logged under its tick, is not scheduler progress,
// and runs again on the next tick.
#[test]
fn throwing_loop_is_logged_and_restarted_next_tick() {
    let src = r#"
export default class T extends LoopingBot {
    loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        throw new Error('boom@' + globalThis.__rs2b0t_host.tick);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    for n in 1..=2 {
        iso.on_game_tick(n);
        assert_eq!(iso.probe("__loops").unwrap(), n);
        assert_eq!(iso.drain_logs(), vec![format!("tick {n}: boom@{n}")]);
        assert!(
            iso.drain_lifecycle().is_empty(),
            "a throw is not loop-settled"
        );
    }
    iso.join();
}

// A failed `onStart` — thrown, or rejected once its wait settles — is
// logged under its tick, and the first `loop()` runs on the next tick.
#[test]
fn failed_on_start_is_logged_and_loop_starts_next_tick() {
    let sync = r#"
export default class T extends LoopingBot {
    onStart() { throw new Error('startboom'); }
    loop() { globalThis.__loops = (globalThis.__loops || 0) + 1; }
}
"#;
    let parked = r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async onStart() {
        await Execution.delayTicks(1);
        throw new Error('startboom');
    }
    loop() { globalThis.__loops = (globalThis.__loops || 0) + 1; }
}
"#;
    // (source, tick onStart fails on)
    for (src, fails) in [(sync, 1), (parked, 2)] {
        let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
        for n in 1..=fails {
            iso.on_game_tick(n);
            assert_eq!(iso.probe("globalThis.__loops || 0").unwrap(), 0);
        }
        let expected = format!("tick {fails}: startboom");
        let logs = iso.drain_logs();
        assert_eq!(
            logs,
            vec![expected],
            "failed onStart must be logged exactly once: {logs:?}"
        );
        iso.on_game_tick(fails + 1);
        assert_eq!(iso.probe("__loops").unwrap(), 1, "loop on the next tick");
        iso.join();
    }
}

// A compat `loop()` that fulfils during a guardian hold is scheduler
// progress (loop-settled), while the gameplay it queued is dropped.
#[test]
fn compat_loop_settled_during_hold_forwards_only_scheduler_progress() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await new Promise((resolve) => {
            const host = globalThis.__rs2b0t_host;
            let tick = host.tick;
            Object.defineProperty(host, 'tick', {
                configurable: true,
                get() { return tick; },
                set(next) {
                    tick = next;
                    if (next === 2) resolve();
                },
            });
        });
        Game.setCameraYaw(5);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    assert!(iso.drain_lifecycle().is_empty(), "loop still pending");
    let mut snap = base_snapshot();
    snap.hold = true;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let _ = iso.probe("true");
    assert_eq!(
        iso.drain_lifecycle(),
        vec![script::interact::InteractReq::LoopSettled],
        "fulfilled loop under hold is scheduler progress"
    );
    assert!(
        iso.drain_interacts().is_empty(),
        "gameplay queued by the held continuation is dropped"
    );
    iso.join();
}

// Manifest native ticks deliver every posted tick to BotHost listeners,
// including while the V2 tick itself is parked.
#[test]
fn native_tick_listeners_fire_every_posted_tick() {
    let src = script_js::native_fixture(
        r#"
import { BotHost } from '../../runtime/BotHost.js';
import { Execution } from '../../api/execution/Execution.js';
globalThis.__fired = [];
BotHost.addTickListener(() => { globalThis.__fired.push(globalThis.__rs2b0t_host.tick); });
export async function tick(api) {
    globalThis.__n = (globalThis.__n || 0) + 1;
    if (globalThis.__n === 2) await Execution.delayTicks(3);
}
"#,
    );
    let iso = LoadIsolate::spawn(src, LoadShape::NativeTick, vec![]).unwrap();
    for n in 1..=8 {
        iso.on_game_tick(n);
    }
    assert_eq!(
        iso.probe("__fired").unwrap(),
        serde_json::json!([1, 2, 3, 4, 5, 6, 7, 8])
    );
    // Parked on tick 2 until tick 5, then runs once per remaining tick.
    assert_eq!(iso.probe("__n").unwrap(), 6);
    iso.join();
}

// Posted stats carry base + effective; Skills.level→base, effective→effective,
// hpFraction = effective(hitpoints)/level(hitpoints) when base > 0.
#[test]
fn isolate_skills_reads_base_effective_and_hp_fraction() {
    let src = r#"
import { Skills } from '../../api/skills/Skills.js';
export default class T extends LoopingBot {
    loop() {
        const tryHit = (fn) => {
            try { return fn(); } catch (e) { return String(e.message || e); }
        };
        globalThis.__probe = {
            xp: tryHit(() => Skills.xp('hitpoints')),
            level: tryHit(() => Skills.level('hitpoints')),
            effective: tryHit(() => Skills.effective('hitpoints')),
            hp: tryHit(() => Skills.hpFraction()),
            missing: tryHit(() => Skills.level('no-such-skill')),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.stats = &[script::native::snapshot_source::StatInput {
        index: 3,
        name: "hitpoints",
        xp: 1500,
        base: 10,
        effective: 7,
    }];
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["xp"], 1500, "Skills.xp → posted xp");
    assert_eq!(value["level"], 10, "Skills.level → posted base");
    assert_eq!(value["effective"], 7, "Skills.effective → posted effective");
    assert_eq!(value["hp"], 0.7, "hpFraction = effective/base");
    let missing = value["missing"].as_str().unwrap_or("");
    assert!(
        missing.contains("not impl"),
        "missing skill throws not impl, got {missing:?}"
    );
    iso.join();
}

// SEC-004 — while the posted blob has hold:true, JS cannot unfreeze by
// writing __rs2b0t_host.hold = false: loop() stays frozen; onPaint may run.
#[test]
fn isolate_js_cannot_clear_host_hold() {
    let src = r#"
export default class T extends LoopingBot {
    loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
    }
    onPaint() {
        globalThis.__rs_paints = (globalThis.__rs_paints || 0) + 1;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    // One unheld tick runs onStart (onPaint waits for it) and the loop.
    let mut snap = ready_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__rs_loops").unwrap(), 1);
    snap.hold = true;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("__rs_loops").unwrap(),
        1,
        "held tick must not run loop()"
    );
    assert_eq!(
        iso.probe("__rs_paints").unwrap(),
        2,
        "onPaint runs while held"
    );
    // JS tries to clear hold; the blob still has hold:true (unchanged delta).
    iso.probe("try { globalThis.__rs2b0t_host.hold = false; } catch (e) {}")
        .unwrap();
    assert_eq!(
        iso.probe("__rs2b0t_host.hold").unwrap(),
        true,
        "JS must not overwrite the posted hold gate"
    );
    iso.on_game_tick(3);
    iso.on_game_tick(4);
    assert_eq!(
        iso.probe("__rs_loops").unwrap(),
        1,
        "loop() must not run after JS cleared hold while blob holds"
    );
    assert_eq!(
        iso.probe("__rs_paints").unwrap(),
        4,
        "onPaint still runs while blob hold is true"
    );
    iso.join();
}

// Task 4 — Execution.delayTicks(n) parks for n posted ticks (dueTick =
// current + n), then the loop continues and re-enters on the next tick.
#[test]
fn isolate_execution_delay_ticks_parks_n_ticks() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            await Execution.delayTicks(2);
            globalThis.__rs_done = true;
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let done = iso.probe("__rs_done");
    assert!(
        done.is_err(),
        "two posted ticks are not enough for delayTicks(2)"
    );
    iso.on_game_tick(3); // dueTick reached: the wait clears
    let done = iso.probe("__rs_done").unwrap();
    assert_eq!(done, true, "delayTicks(2) settled after two posted ticks");
    iso.on_game_tick(4);
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(loops, 2, "loop re-enters after delayTicks");
    iso.join();
}

// Task 4 — Execution.delay(ms) parks on wall-clock time (isolate time):
// after the wait elapses the next posted tick settles it.
#[test]
fn isolate_execution_delay_parks_on_wall_clock() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            await Execution.delay(100);
            globalThis.__rs_done = true;
        }
    }
}
"#;
    let iso = spawn_ready(src.to_string(), LoadShape::CompatClass, vec![]);
    iso.on_game_tick(1);
    std::thread::sleep(std::time::Duration::from_millis(140));
    iso.on_game_tick(2); // wall clock elapsed: the wait settles
    let done = iso.probe("__rs_done").unwrap();
    assert_eq!(
        done, true,
        "delay(100) settled after the wall clock elapsed"
    );
    iso.on_game_tick(3);
    let loops = iso.probe("__rs_loops").unwrap();
    assert_eq!(loops, 2, "loop re-enters after delay");
    iso.join();
}

// Task 4 — delayUntil with a never-true cond resolves false on timeout.
#[test]
fn isolate_execution_delay_until_times_out_false() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            globalThis.__rs_ok = null;
            globalThis.__rs_ok = await Execution.delayUntil(() => false, 100);
        }
    }
}
"#;
    let iso = spawn_ready(src.to_string(), LoadShape::CompatClass, vec![]);
    iso.on_game_tick(1);
    std::thread::sleep(std::time::Duration::from_millis(140));
    iso.on_game_tick(2); // timeout elapsed: the wait resolves false
    let ok = iso.probe("__rs_ok").unwrap();
    assert_eq!(ok, false, "delayUntil times out to false");
    iso.join();
}

#[test]
fn isolate_execution_delay_until_ticks_resolves_on_cond_or_budget() {
    let src = r#"
import { Execution } from '../../api/execution/Execution.js';
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__rs_loops = (globalThis.__rs_loops || 0) + 1;
        if (globalThis.__rs_loops === 1) {
            globalThis.__rs_ok = null;
            globalThis.__rs_ok = await Execution.delayUntilTicks(
                () => Game.tick() >= 3,
                4,
            );
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    iso.on_game_tick(2);
    let pending = iso.probe("__rs_ok").unwrap();
    assert_eq!(
        pending,
        serde_json::Value::Null,
        "still parked before tick 3"
    );
    iso.on_game_tick(3);
    let ok = iso.probe("__rs_ok").unwrap();
    assert_eq!(
        ok, true,
        "delayUntilTicks resolves true when the cond holds"
    );
    iso.join();
}

// Task 9b — a posted FlatBuffer snapshot is what Game/Inventory/Skills/
// EventSignal read: `Inventory.count` sums the inv rows by name
// (case-insensitive), `EventSignal.pending()` is hold OR ours as posted,
// `Skills.xp`/`index` scan the stats rows, and `Game.tile()`/`ingame()`
// read the posted `here`/`ingame`. Only the fields the host posts — no
// World clone. The blob is FlatBuffers (never a JSON string).
#[test]
fn isolate_reads_posted_fb_snapshot_blob() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
import { Inventory } from '../../api/inventory/Inventory.js';
import { Skills } from '../../api/skills/Skills.js';
import { EventSignal } from '../../api/execution/EventSignal.js';
export default class T extends LoopingBot {
    capture() {
        globalThis.__probe = {
            bones: Inventory.count('Bones'),
            drag: Inventory.count('Dragon bones'),
            pending: EventSignal.pending(),
            xp: Skills.xp('prayer'),
            idx: Skills.index('prayer'),
            tile: Game.tile(),
            ingame: Game.ingame(),
        };
    }
    loop() { this.capture(); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.tick = 1;
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3200,
        z: 3200,
        level: 0,
    });
    snap.ingame = true;
    let inv = [nc(Some("Bones"), 2)];
    snap.inv = &inv;
    snap.stats = &[script::native::snapshot_source::StatInput {
        index: 5,
        name: "prayer",
        xp: 1300,
        base: 10,
        effective: 10,
    }];
    // `ours` (not hold, which freezes loop()) makes pending() true.
    snap.ours = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").expect("posted snapshot reads back");
    assert_eq!(
        value["bones"], 2,
        "Inventory.count('Bones') sums the posted inv row"
    );
    assert_eq!(value["drag"], 0, "a name never posted fails closed to 0");
    assert_eq!(
        value["pending"], true,
        "EventSignal.pending() reads the posted flags"
    );
    assert_eq!(value["xp"], 1300, "Skills.xp reads the posted stats row");
    assert_eq!(
        value["idx"], 0,
        "Skills.index finds the posted stat by name"
    );
    assert_eq!(
        value["tile"]["x"], 3200,
        "Game.tile() reads the posted here tile"
    );
    assert_eq!(value["ingame"], true, "Game.ingame() reads the posted flag");
    iso.join();
}

// OPT-007: the isolate thread forwards ignoredRandoms when it changes;
// the host reads the cache without a probe recv_timeout round-trip.
#[test]
fn ignored_randoms_cache_fills_without_probe() {
    let src = r#"
export default class T extends LoopingBot {
    ignoredRandoms() { return ['swarm']; }
    loop() {}
}
"#;
    let iso = spawn_ready(src.to_string(), LoadShape::CompatClass, vec![]);
    iso.on_game_tick(1);
    let deadline = Instant::now() + Duration::from_millis(500);
    let list = loop {
        let list = iso.ignored_randoms();
        if list == ["swarm"] {
            break list;
        }
        if Instant::now() >= deadline {
            panic!("ignored_randoms cache expected ['swarm'], got {list:?} (probe path?)");
        }
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(list, vec!["swarm".to_string()]);
    // Park the isolate on tick 2; cache read must not probe.
    let src_block = r#"
export default class T extends LoopingBot {
    ignoredRandoms() { return ['swarm']; }
    loop() { if (globalThis.__rs_tick >= 2) { while (true) {} } }
}
"#;
    let iso_block = spawn_ready(src_block.to_string(), LoadShape::CompatClass, vec![]);
    iso_block.on_game_tick(1);
    thread::sleep(Duration::from_millis(50));
    iso_block.on_game_tick(2);
    thread::sleep(Duration::from_millis(20));
    let block_list = iso_block.ignored_randoms();
    assert_eq!(
        block_list,
        vec!["swarm".to_string()],
        "cached list readable while a later tick is in flight"
    );
    iso.join();
    iso_block.join();
}

// The ignore list crosses only when it changes — including back to empty.
#[test]
fn ignored_randoms_forward_each_change() {
    let src = r#"
export default class T extends LoopingBot {
    ignoredRandoms() { return globalThis.__ignore || []; }
    loop() {}
}
"#;
    let iso = spawn_ready(src.to_string(), LoadShape::CompatClass, vec![]);
    iso.probe("globalThis.__ignore = ['swarm']; true").unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("1");
    assert_eq!(iso.ignored_randoms(), vec!["swarm".to_string()]);
    iso.on_game_tick(2);
    let _ = iso.probe("1");
    assert_eq!(iso.ignored_randoms(), vec!["swarm".to_string()]);
    iso.probe("globalThis.__ignore = []; true").unwrap();
    iso.on_game_tick(3);
    let _ = iso.probe("1");
    assert!(
        iso.ignored_randoms().is_empty(),
        "the cleared list reaches the host"
    );
    iso.join();
}

// R4: the tick's after-tick read is one call, but a malformed paint record
// costs only the frame — the tick's log lines still arrive.
#[test]
fn malformed_paint_record_keeps_the_ticks_logs() {
    let src = script_js::native_fixture(
        "export function tick(api) { const h = globalThis.__rs2b0t_host; \
               h.paint = 'not a frame'; (h.log ||= []).push('still logged'); }",
    );
    let iso = LoadIsolate::spawn(src, LoadShape::NativeTick, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("1");
    let logs = iso.drain_logs();
    assert!(logs.iter().any(|l| l == "still logged"), "{logs:?}");
    assert!(
        logs.iter()
            .any(|line| line.starts_with("tick 1: paint eval: ")),
        "{logs:?}"
    );
    iso.join();
}

// Task 9c — snapshot deltas: host-play posts `tick` every post and only
// the fields that changed vs the last post (keyframe on Start). The
// isolate merges the delta onto the last JS snapshot object — an omitted
// table keeps its prior value, it never clears to empty. The first post
// (keyframe) carries every field.
#[test]
fn isolate_snapshot_delta_merges_onto_last_js_snapshot() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
import { EventSignal } from '../../api/execution/EventSignal.js';
export default class T extends LoopingBot {
    capture() {
        globalThis.__probe = {
            bones: Inventory.count('Bones'),
            pending: EventSignal.pending(),
        };
    }
    loop() { this.capture(); }
    // Guardian hold still calls onPaint (loaded scene, onStart done) —
    // pending flips while held.
    onPaint() { this.capture(); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();

    // First post is the keyframe: the inv table is present.
    let mut snap = ready_snapshot();
    let inv = [nc(Some("Bones"), 2)];
    snap.inv = &inv;
    let (keyframe, fp1) = script_js::wire::encode_snapshot_delta(None, &snap, false);
    let kf = script_js::wire::decode_snapshot(&keyframe).expect("keyframe decodes");
    assert!(kf.has_inv(), "keyframe carries the inv table");
    iso.post_snapshot(keyframe);
    iso.on_game_tick(1);

    // Second post: inv unchanged -> the buffer has no inv table, and the
    // isolate keeps the last JS rows (Inventory.count still 2).
    let (delta, fp2) = script_js::wire::encode_snapshot_delta(Some(&fp1), &snap, false);
    let view = script_js::wire::decode_snapshot(&delta).expect("delta decodes");
    assert!(!view.has_inv(), "second buffer has no inv table");
    iso.post_snapshot(delta);
    iso.on_game_tick(2);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value["bones"], 2,
        "Inventory.count still 2 after an inv-less delta"
    );

    // Third post: inv count 1 -> the inv table comes back and count reads 1.
    let inv = [nc(Some("Bones"), 1)];
    snap.inv = &inv;
    let (delta, fp3) = script_js::wire::encode_snapshot_delta(Some(&fp2), &snap, false);
    assert!(
        script_js::wire::decode_snapshot(&delta).unwrap().has_inv(),
        "changed inv is carried"
    );
    iso.post_snapshot(delta);
    iso.on_game_tick(3);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["bones"], 1, "Inventory.count reads the posted 1");

    // Hold flip without an inv change -> hold present, inv still omitted,
    // EventSignal.pending() flips true while the inv rows are untouched.
    snap.hold = true;
    let (delta, _fp4) = script_js::wire::encode_snapshot_delta(Some(&fp3), &snap, false);
    let view = script_js::wire::decode_snapshot(&delta).expect("delta decodes");
    assert!(!view.has_inv(), "inv omitted by the hold-only delta");
    assert!(view.hold(), "hold flip is carried");
    iso.post_snapshot(delta);
    iso.on_game_tick(4);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["pending"], true, "hold flip reads pending true");
    assert_eq!(value["bones"], 1, "inv untouched by the hold-only delta");
    iso.join();
}

// Task 9b — EventSignal.pending() is hold OR ours, as the host posted them
// (the FlatBuffer blob carries both flags).
#[test]
fn isolate_event_signal_pending_tracks_hold_or_ours() {
    let src = r#"
import { EventSignal } from '../../api/execution/EventSignal.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = EventSignal.pending();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.ours = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, true, "ours alone makes pending() true");
    iso.join();
}

// Task 5 — without a posted snapshot inventory count is 0, pending is
// false, Skills.index is -1. Skills.xp/level/hpFraction throw `not impl`
// rather than a fake 0 / full HP.
#[test]
fn isolate_snapshot_reads_fail_closed_without_a_post() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
import { Skills } from '../../api/skills/Skills.js';
import { EventSignal } from '../../api/execution/EventSignal.js';
export default class T extends LoopingBot {
    loop() {
        const tryHit = (fn) => {
            try { return fn(); } catch (e) { return String(e.message || e); }
        };
        globalThis.__probe = {
            bones: Inventory.count('Bones'),
            pending: EventSignal.pending(),
            xp: tryHit(() => Skills.xp('prayer')),
            idx: Skills.index('prayer'),
            level: tryHit(() => Skills.level('prayer')),
            hp: tryHit(() => Skills.hpFraction()),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["bones"], 0, "no posted snapshot: count 0");
    assert_eq!(value["pending"], false, "no posted snapshot: not pending");
    assert_eq!(value["idx"], -1, "no posted snapshot: index -1");
    let xp = value["xp"].as_str().unwrap_or("");
    let level = value["level"].as_str().unwrap_or("");
    let hp = value["hp"].as_str().unwrap_or("");
    assert!(
        xp.contains("not impl"),
        "no posted stats: xp throws, got {xp:?}"
    );
    assert!(
        level.contains("not impl"),
        "no posted stats: level throws, got {level:?}"
    );
    assert!(
        hp.contains("not impl"),
        "no posted hitpoints: hpFraction throws, got {hp:?}"
    );
    iso.join();

    let src = "import { Inventory } from '../../api/inventory/Inventory.js'; export default class T extends LoopingBot { loop() { globalThis.__probe = Inventory.first('Bones'); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert!(
        value.is_null(),
        "no posted snapshot: first fails closed to null"
    );
    iso.join();
}

// The live BoneBurier path: `Inventory.first` returns the held item and
// its `interact('Bury')` queues a held-item request for the host to
// dispatch — never a throw.
#[test]
fn isolate_inventory_first_queues_a_held_interact() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        const bones = Inventory.first('Bones');
        globalThis.__probe = bones ? bones.interact('Bury') : 'none';
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [nc(Some("Bones"), 5)];
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, true, "interact accepts the queue");
    let reqs = iso.drain_interacts();
    assert_eq!(
        reqs,
        vec![script::interact::InteractReq::Held {
            name: "Bones".into(),
            action: "Bury".into(),
            slot: None,
            target_item_id: None,
        }],
        "first().interact('Bury') queues the held op"
    );
    iso.join();
}

// The BoneBurier onStart gate: `reader.inventorySize()` mirrors the inv
// tab slot count the host posts (0 while tutorial-locked, 28 once bound).
#[test]
fn isolate_reader_inventory_size_mirrors_the_posted_tab_slot_count() {
    let src = r#"
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = reader.inventorySize();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.inv_size = 28;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value, 28,
        "reader.inventorySize() reads the posted slot count"
    );
    iso.join();
}

#[test]
fn isolate_inventory_is_full_uses_posted_inv_size_not_twenty_eight() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            full: Inventory.isFull(),
            free: Inventory.free(),
            used: Inventory.used(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [nc(Some("Bones"), 5)];
    snap.inv = &inv;
    snap.inv_size = 0;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value,
        serde_json::json!({"full": false, "free": 0, "used": 1}),
        "inv_size 0 is tutorial-locked, not a fabricated 28-slot pack"
    );
    iso.join();
}

#[test]
fn reader_scene_and_bank_side_use_posted_facts_without_inventory_fallback() {
    let src = r#"
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        const rows = reader.bankSideItems();
        if (rows.length) { rows[0].name = 'changed'; rows[0].ops[0] = 'changed'; }
        globalThis.__probe = { state: reader.sceneState(), side: reader.bankSideItems() };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [nc(Some("Ordinary inventory"), 1)];
    let ops = ["Deposit-1".to_string()];
    let side = [script::native::snapshot_source::ItemRowInput {
        slot: 2,
        ..item_row(1741, Some("Leather"), 3, &ops, false, -1, 2006)
    }];
    snap.inv = &inv;
    snap.bank_side = &side;
    snap.scene_state = 1;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["state"], 1);
    assert_eq!(
        value["side"],
        serde_json::json!([
            {"slot": 2, "id": 1741, "name": "Leather", "count": 3,
             "ops": ["Deposit-1"], "comId": 2006}
        ])
    );
    snap.bank_side = &[];
    snap.scene_state = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        serde_json::json!({"state": 2, "side": []})
    );
    iso.join();
}

#[test]
fn isolate_reader_preserves_chat_choice_id_without_inventing_other_component_ids() {
    let src = r#"
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        this.log('chatContinue:' + reader.chatContinueComId());
        this.log('bank:' + reader.bankComId());
        this.log('opt:' + JSON.stringify(reader.chatOptions()));
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.chat_continue = true;
    snap.bank_open = true;
    let opts = [script::native::snapshot_source::ChatOptionInput {
        text: "Yes",
        com_id: 2468,
    }];
    snap.chat_options = &opts;
    post_snapshot_with_client_adapter(&iso, &snap, client_adapter_facts(None, -1, -1, &[]));
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().any(|l| l.contains("chatContinue:-1")),
        "an open chat without a posted continue control returns -1: {logs:?}"
    );
    assert!(
        logs.iter().any(|l| l.contains("bank:-1")),
        "an open bank without a posted component returns -1: {logs:?}"
    );
    assert!(
        logs.iter()
            .any(|l| l.contains("opt:") && l.contains("\"comId\":2468")),
        "chat choice must retain its exact posted component id: {logs:?}"
    );
    iso.join();
}

#[test]
fn isolate_chat_dialog_make_x_clicks_posted_button_not_adjacent() {
    let src = r#"
import { ChatDialog } from '../../api/ui/dialogue/ChatDialog.js';
export default class T extends LoopingBot {
    async loop() {
        await ChatDialog.makeX('Cannonball', 27);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let buttons = [script::native::snapshot_source::MakeButtonInput {
        qty: -1,
        com_id: 42,
    }];
    let products = [script::native::snapshot_source::MakeProductInput {
        object_id: 2,
        name: "Cannonball",
        buttons: &buttons,
    }];
    snap.make_products = &products;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let reqs = iso.drain_interacts();
    assert_eq!(
        reqs.iter()
            .filter(|r| matches!(r, script::interact::InteractReq::IfButton { .. }))
            .count(),
        1,
        "makeX must not invent comId+1: {reqs:?}"
    );
    assert!(
        reqs.iter().any(|r| matches!(
            r,
            script::interact::InteractReq::IfButton { component_id: 42 }
        )),
        "makeX clicks the posted qty button: {reqs:?}"
    );
    assert!(
        !reqs
            .iter()
            .any(|r| matches!(r, script::interact::InteractReq::AnswerCount { .. })),
        "a closed count dialog must not receive Answer-Count: {reqs:?}"
    );
    iso.join();
}

#[test]
fn isolate_equipment_equip_queues_wear_when_inv_ops_empty() {
    let src = r#"
import { Equipment } from '../../api/equipment/Equipment.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Equipment.equip('Staff of fire');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [item_row(1387, Some("Staff of fire"), 1, &[], false, -1, 0)];
    snap.inv = &inv;
    snap.inv_size = 28;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::Wear {
            name: "Staff of fire".into(),
            id: None,
            slot: None,
        }],
        "empty posted ops must still name-map onto host Wear"
    );
    iso.join();
}

#[test]
fn isolate_equipment_unequip_queues_host_unequip_not_wear() {
    let src = r#"
import { Equipment } from '../../api/equipment/Equipment.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Equipment.unequip('Iron chainbody');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let worn = [item_row(1101, Some("Iron chainbody"), 1, &[], false, -1, 0)];
    snap.equipment = &worn;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::Unequip {
            name: "Iron chainbody".into()
        }],
        "a worn item's unequip is one host Unequip, never a Wear"
    );
    iso.join();
}

#[test]
fn isolate_chat_dialog_make_x_queues_answer_count_after_button() {
    let src = r#"
import { ChatDialog } from '../../api/ui/dialogue/ChatDialog.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await ChatDialog.makeX('Willow shortbow', 27);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let buttons = [script::native::snapshot_source::MakeButtonInput {
        qty: -1,
        com_id: 42,
    }];
    let products = [script::native::snapshot_source::MakeProductInput {
        object_id: 50,
        name: "Willow shortbow",
        buttons: &buttons,
    }];
    snap.make_products = &products;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::IfButton { component_id: 42 }],
        "first tick clicks the posted Make-X button"
    );
    iso.on_game_tick(2);
    let _ = iso.probe("1 + 1");
    assert!(
        iso.drain_interacts().is_empty(),
        "a closed count dialog must not receive Answer-Count"
    );
    snap.count_dialog_open = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(3);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::AnswerCount { value: 27 }],
        "Answer-Count waits for the posted count dialog"
    );
    iso.join();
}

// Banking opening preserves the exact nearest-booth identity posted in the
// snapshot so dispatch cannot retarget between observation and action.
#[test]
fn isolate_banking_open_logs_local_route_and_queues_open_booth_without_walk() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__routes = [];
        globalThis.__rs_ok = await Banking.open({
            stand: { x: 300, z: 100, level: 0 },
            log: message => globalThis.__routes.push(message),
        });
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 199,
        z: 100,
        level: 0,
    });
    input.booths = &[script::native::snapshot_source::TileInput {
        x: 200,
        z: 100,
        level: 0,
    }];
    input.nearest_booth = Some(script::native::snapshot_source::NearestBoothInput {
        x: 200,
        z: 100,
        level: 0,
        id: 2213,
        name: "Bank booth",
        op: "Use-quickly",
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        slot.probe("__routes[0] ?? null").unwrap(),
        serde_json::json!("bank: booth within 14 — opening here (skip long walk)"),
        "the selected local route must reach the caller before the booth opens"
    );
    assert_eq!(
        actions.len(),
        1,
        "Banking.open starts one native booth action"
    );
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::OpenBooth {
            x: 200,
            z: 100,
            level: 0,
            id: 2213,
            ..
        }
    ));
    assert_eq!(
        slot.probe("typeof globalThis.__rs_ok").unwrap(),
        serde_json::json!("undefined"),
        "the open promise remains pending before host dispatch"
    );
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    input.bank_open = true;
    input.bank_generation = 1;
    tick_bank_slot(&mut slot, &mut input, 2, 0, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("typeof globalThis.__rs_ok").unwrap(),
        serde_json::json!("undefined"),
        "an open bank without its item list is not ready"
    );
    input.bank_loaded = true;
    tick_bank_slot(&mut slot, &mut input, 3, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__rs_ok").unwrap(),
        serde_json::json!(true)
    );
    slot.stop();
}

#[test]
fn isolate_banking_open_logs_local_bank_route_and_queues_walk() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__messages = [];
        globalThis.__opened = await Banking.open({
            stand: { x: 300, z: 100, level: 0 },
            log: message => globalThis.__messages.push(message),
        });
    }
}
"#;
    let bank_tile = api::snapshot::WorldTile {
        x: 110,
        z: 100,
        level: 0,
    };
    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank::new("Draynor", bank_tile),
    ]));
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        slot.probe("__messages[0] ?? null").unwrap(),
        serde_json::json!("bank: local Draynor bank — using it instead of distant preset"),
        "the local-bank route message reaches the caller"
    );
    let [walk] = actions.as_slice() else {
        panic!("the local-bank route must queue one walk");
    };
    let script::native::HostEffect::Walk(request) = &walk.effect else {
        panic!("the local-bank route must queue a native walk");
    };
    assert_eq!(request.target, bank_tile);
    slot.stop();
}

#[test]
fn isolate_banking_open_logs_known_bank_access_after_walk() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    static NPC_BANK: api::named_banks::BankDefinition = api::named_banks::BankDefinition {
        name: "Shilo Village",
        tile: api::snapshot::WorldTile {
            x: 300,
            z: 100,
            level: 0,
        },
        approach: None,
        skill: None,
        quest: None,
        setting: None,
        object: None,
        open_first: None,
        npc: Some(api::named_banks::BankOperation {
            name: "Banker",
            op: "Talk-to",
        }),
        choose: Some("Bank"),
    };
    static OBJECT_BANK: api::named_banks::BankDefinition = api::named_banks::BankDefinition {
        name: "Falador East",
        tile: api::snapshot::WorldTile {
            x: 300,
            z: 100,
            level: 0,
        },
        approach: None,
        skill: None,
        quest: None,
        setting: None,
        object: Some(api::named_banks::BankOperation {
            name: "Bank booth",
            op: "Use-quickly",
        }),
        open_first: None,
        npc: None,
        choose: None,
    };
    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__messages = [];
        globalThis.__opened = await Banking.open({
            stand: { x: 300, z: 100, level: 0 },
            log: message => globalThis.__messages.push(message),
        });
    }
}
"#;
    let talk = ["Talk-to".to_string()];
    let bankers = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 1,
        name: Some("Banker"),
        x: 300,
        z: 100,
        level: 0,
        distance: 0,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &talk,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 300,
        nz: 100,
        shape: 0,
        angle: 0,
    }];
    let use_quickly = ["Use-quickly".to_string()];
    let booths = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 2213,
        name: Some("Bank booth"),
        x: 300,
        z: 100,
        level: 0,
        distance: 0,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &use_quickly,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 300,
        nz: 100,
        shape: 10,
        angle: 0,
    }];
    for (definition, expected) in [
        (&NPC_BANK, "bank: Shilo Village uses npc access"),
        (&OBJECT_BANK, "bank: Falador East uses object access"),
    ] {
        let bank_tile = definition.tile;
        let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
            api::named_banks::NamedBank {
                name: definition.name,
                tile: bank_tile,
                definition: Some(definition),
                routable: true,
            },
        ]));
        let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
        let mut input = base_snapshot();
        input.here = Some(script::native::snapshot_source::TileInput {
            x: 100,
            z: 100,
            level: 0,
        });
        let mut snapshot = api::snapshot::GameSnapshot::new();
        tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
        let actions = slot.take_actions();
        let [walk] = actions.as_slice() else {
            panic!("known-bank access must queue one walk");
        };
        let script::native::HostEffect::Walk(request) = &walk.effect else {
            panic!("known-bank access must queue a native walk");
        };
        assert_eq!(request.target, bank_tile);
        assert_eq!(
            slot.probe("__messages.length").unwrap(),
            serde_json::json!(0),
            "the access method is not logged before the stand walk succeeds"
        );
        accept_bank_walk(&mut slot, walk, 1);
        input.here = Some(script::native::snapshot_source::TileInput {
            x: bank_tile.x,
            z: bank_tile.z,
            level: bank_tile.level,
        });
        if definition.npc.is_some() {
            input.npcs = &bankers;
        } else {
            input.locs = &booths;
        }
        tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
        let actions = slot.take_actions();
        assert_eq!(
            slot.probe("__messages[0] ?? null").unwrap(),
            serde_json::json!(expected),
            "the access method reaches the caller after arrival"
        );
        let [open] = actions.as_slice() else {
            panic!("the selected access action must share the log tick");
        };
        let request = bank_interaction(open);
        if definition.npc.is_some() {
            assert!(matches!(request, script::interact::InteractReq::Npc { .. }));
        } else {
            assert!(matches!(
                request,
                script::interact::InteractReq::OpenBooth { .. }
            ));
        }
        slot.stop();
    }

    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank {
            name: NPC_BANK.name,
            tile: NPC_BANK.tile,
            definition: Some(&NPC_BANK),
            routable: true,
        },
    ]));
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    let [walk] = actions.as_slice() else {
        panic!("a known bank must start its stand walk");
    };
    let authority = walk.authority();
    slot.slot.complete_native_walk(
        &authority,
        script::native::WalkReceipt {
            request_id: walk.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: walk.run(),
                tick: 1,
                sequence: 1,
            },
            goal: None,
            end: script::native::WalkEnd::NoPath,
            blocked: None,
            detail: None,
            refusal: None,
            assessment: None,
            escape: None,
            prereq_allow: None,
        },
    );
    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("__messages.includes('bank: Shilo Village uses npc access')")
            .unwrap(),
        serde_json::json!(false),
        "a failed stand walk without obstacles does not claim access"
    );
    slot.stop();
}

fn assert_npc_access_log_for_walk_result(
    obstacles: &str,
    walk_end: script::native::WalkEnd,
    expected_log: bool,
) {
    static BANK: api::named_banks::BankDefinition = api::named_banks::BankDefinition {
        name: "Shilo Village",
        tile: api::snapshot::WorldTile {
            x: 300,
            z: 100,
            level: 0,
        },
        approach: None,
        skill: None,
        quest: None,
        setting: None,
        object: None,
        open_first: None,
        npc: Some(api::named_banks::BankOperation {
            name: "Banker",
            op: "Talk-to",
        }),
        choose: Some("Bank"),
    };
    let source = format!(
        r#"
import {{ Banking }} from '../../api/bank/Banking.js';
export default class T extends LoopingBot {{
    async loop() {{
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__messages = [];
        await Banking.open({{
            stand: {{ x: 300, z: 100, level: 0 }},
            obstacles: {obstacles},
            log: message => globalThis.__messages.push(message),
        }});
    }}
}}
"#
    );
    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank {
            name: BANK.name,
            tile: BANK.tile,
            definition: Some(&BANK),
            routable: true,
        },
    ]));
    let mut slot = new_bank_slot(&source, LoadShape::CompatClass, banks);
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    let [walk] = actions.as_slice() else {
        panic!("known-bank access must start its stand walk");
    };
    let authority = walk.authority();
    slot.slot.complete_native_walk(
        &authority,
        script::native::WalkReceipt {
            request_id: walk.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: walk.run(),
                tick: 1,
                sequence: 1,
            },
            goal: None,
            end: walk_end,
            blocked: None,
            detail: None,
            refusal: None,
            assessment: None,
            escape: None,
            prereq_allow: None,
        },
    );
    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("__messages.includes('bank: Shilo Village uses npc access')")
            .expect("bank access log probe must succeed after the walk result"),
        serde_json::json!(expected_log),
        "bank access logging follows trimmed caller obstacles"
    );
    slot.stop();
}

#[test]
fn isolate_banking_open_logs_known_bank_access_for_obstacle_no_path() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    assert_npc_access_log_for_walk_result(
        r#"["  Door  ", "   "]"#,
        script::native::WalkEnd::NoPath,
        true,
    );
}

#[test]
fn isolate_banking_open_skips_known_bank_access_for_blocked_walk_without_obstacles() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    assert_npc_access_log_for_walk_result(r#"["   "]"#, script::native::WalkEnd::Blocked, false);
}

static DRAYNOR_BANK: api::named_banks::BankDefinition = api::named_banks::BankDefinition {
    name: "Draynor",
    tile: api::snapshot::WorldTile {
        x: 3093,
        z: 3243,
        level: 0,
    },
    approach: None,
    skill: None,
    quest: None,
    setting: None,
    object: None,
    open_first: None,
    npc: None,
    choose: None,
};

#[test]
fn isolate_banking_open_logs_explicit_fallback_destination() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__messages = [];
        globalThis.__opened = await Banking.open({
            destination: {
                name: 'Draynor',
                tile: { x: 3093, z: 3243, level: 0 },
            },
            log: message => globalThis.__messages.push(message),
        });
    }
}
"#;
    let stand_tile = api::snapshot::WorldTile {
        x: 3091,
        z: 3243,
        level: 0,
    };
    let catalog_tile = DRAYNOR_BANK.tile;
    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank {
            name: DRAYNOR_BANK.name,
            tile: stand_tile,
            definition: Some(&DRAYNOR_BANK),
            routable: true,
        },
    ]));
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        slot.probe("__messages[0] ?? null").unwrap(),
        serde_json::json!("no booth in scene — web-walking to the Draynor bank at (3093, 3243, 0)"),
        "the explicit fallback destination message reaches the caller"
    );
    let [walk] = actions.as_slice() else {
        panic!("the fallback destination must queue one walk");
    };
    let script::native::HostEffect::Walk(request) = &walk.effect else {
        panic!("the fallback destination must queue a native walk");
    };
    assert_eq!(request.target, catalog_tile);
    slot.stop();
}

#[test]
fn isolate_banking_open_logs_selected_fallback_bank() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__messages = [];
        globalThis.__opened = await Banking.open({
            log: message => globalThis.__messages.push(message),
        });
    }
}
"#;
    let stand_tile = api::snapshot::WorldTile {
        x: 3091,
        z: 3243,
        level: 0,
    };
    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank {
            name: DRAYNOR_BANK.name,
            tile: stand_tile,
            definition: Some(&DRAYNOR_BANK),
            routable: true,
        },
    ]));
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    let [pick] = actions.as_slice() else {
        panic!("the fallback route must request native bank selection");
    };
    let script::native::HostEffect::BankPick(_) = &pick.effect else {
        panic!("the fallback route must request native bank selection");
    };
    let authority = pick.authority();
    slot.slot.complete_native_bank_pick(
        &authority,
        script::native_bank::BankPickReceipt {
            request_id: pick.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: pick.run(),
                tick: 1,
                sequence: 1,
            },
            outcome: script::native_bank::BankPickOutcome::Selected(
                script::native_bank::SelectedBank {
                    bank_index: 0,
                    access_tile: stand_tile,
                    kind: script::native_bank::PickKind::Reachable,
                    access: None,
                },
            ),
        },
    );
    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        slot.probe("__messages[0] ?? null").unwrap(),
        serde_json::json!("no booth in scene — web-walking to the Draynor bank at (3093, 3243, 0)"),
        "the selected fallback bank message reaches the caller"
    );
    let [walk] = actions.as_slice() else {
        panic!("the selected fallback bank must queue one walk");
    };
    let script::native::HostEffect::Walk(request) = &walk.effect else {
        panic!("the selected fallback bank must queue a native walk");
    };
    assert_eq!(request.target, stand_tile);
    slot.stop();
}

#[test]
fn isolate_banking_open_logs_visible_booth_tile() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__messages = [];
        globalThis.__opened = await Banking.open({
            preferNearby: false,
            log: message => globalThis.__messages.push(message),
        });
    }
}
"#;
    let actions = ["Use-quickly".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 2213,
        name: Some("Bank booth"),
        x: 101,
        z: 100,
        level: 0,
        distance: 1,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 10,
        angle: 0,
    }];
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    input.locs = &locs;
    input.nearest_booth = Some(nearest_booth_input(101, 100, 0, "Bank booth"));
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        slot.probe("__messages[0] ?? null").unwrap(),
        serde_json::json!("bank: opening visible 'Bank booth' at (101, 100, 0)"),
        "the visible-booth message includes the selected tile"
    );
    assert_eq!(actions.len(), 1, "the visible booth queues one interaction");
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::OpenBooth {
            x: 101,
            z: 100,
            level: 0,
            id: 2213,
            ..
        }
    ));
    slot.stop();
}

#[test]
fn isolate_bank_open_nearest_and_open_booth_queue_open_booth() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let sources = [
        r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__opened = await Bank.openNearest('Bank booth', 'Use-quickly');
    }
}
"#,
        r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__opened = await Bank.openBooth(
            { x: 100, z: 100, level: 0 },
            'Bank booth',
            'Use-quickly',
        );
    }
}
"#,
    ];
    let use_quickly = ["Use-quickly".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 2213,
        name: Some("Bank booth"),
        x: 101,
        z: 100,
        level: 0,
        distance: 1,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &use_quickly,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 10,
        angle: 0,
    }];
    for source in sources {
        let mut slot = new_bank_slot(source, LoadShape::CompatClass, empty_named_banks());
        let mut input = base_snapshot();
        input.here = Some(script::native::snapshot_source::TileInput {
            x: 100,
            z: 100,
            level: 0,
        });
        input.locs = &locs;
        input.nearest_booth = Some(script::native::snapshot_source::NearestBoothInput {
            x: 101,
            z: 100,
            level: 0,
            id: 2213,
            name: "Bank booth",
            op: "Use-quickly",
        });
        let mut snapshot = api::snapshot::GameSnapshot::new();
        tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
        let actions = slot.take_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            bank_interaction(&actions[0]),
            script::interact::InteractReq::OpenBooth {
                x: 101,
                z: 100,
                level: 0,
                id: 2213,
                name: Some(name),
                action: Some(action),
            } if name == "Bank booth" && action == "Use-quickly"
        ));
        assert_eq!(
            slot.probe("typeof globalThis.__opened").unwrap(),
            serde_json::json!("undefined"),
            "the native open promise awaits the host action"
        );
        slot.stop();
    }
}

#[test]
fn isolate_bank_access_with_long_name_logs_and_resolves_false() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let name = "x".repeat(300);
    let src = format!(
        r#"
import {{ Bank }} from '../../api/bank/Bank.js';
export default class T extends LoopingBot {{
    async loop() {{
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__done = false;
        globalThis.__result = 'pending';
        globalThis.__logs = [];
        globalThis.__result = await Bank.openNearestAccess(
            {{ name: {name:?}, op: 'Use' }},
            (message) => {{
                globalThis.__logs.push(message);
            }},
        );
        globalThis.__done = true;
    }}
}}
"#
    );
    let mut slot = new_bank_slot(&src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    for tick in 1..=3 {
        tick_bank_slot(&mut slot, &mut input, tick, -1, -1, &mut snapshot);
        assert!(
            slot.take_actions().is_empty(),
            "a missing object should not emit an interaction"
        );
        if slot.probe("__done").unwrap() == serde_json::json!(true) {
            break;
        }
    }

    assert_eq!(
        slot.probe("__done").unwrap(),
        serde_json::json!(true),
        "the long-name opening should resolve instead of failing in its log prompt"
    );
    assert_eq!(slot.probe("__result").unwrap(), serde_json::json!(false));
    assert_eq!(slot.probe("__logs.length").unwrap(), serde_json::json!(1));
    let log = slot
        .probe("__logs[0]")
        .unwrap()
        .as_str()
        .expect("the log callback receives text")
        .to_owned();
    assert!(log.starts_with("no usable '"));
    assert_eq!(
        log.len() + 6,
        api::script_contract::PROMPT_ARGS_MAX_BYTES,
        "only the log text is truncated; the one-string binary argument fills the prompt budget"
    );
    assert!(
        slot.slot.last_error().is_none(),
        "the log prompt must not fail: {:?}",
        slot.slot.last_error()
    );
    slot.stop();
}

#[test]
fn isolate_banking_open_reaches_the_preset_access_and_waits_for_loaded_stock() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Banking.open({
            stand: { x: 150, z: 150, level: 0 },
            boothName: 'Bank chest',
            boothOp: 'Bank',
        });
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let bank = ["Bank".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 4483,
        name: Some("Bank chest"),
        x: 151,
        z: 150,
        level: 0,
        distance: 50,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &bank,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 10,
        angle: 0,
    }];
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    input.locs = &locs;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1, "the preset starts its real approach walk");
    let script::native::HostEffect::Walk(request) = &actions[0].effect else {
        panic!("the bank preset must emit a native walk");
    };
    assert_eq!(
        request.target,
        api::snapshot::WorldTile {
            x: 150,
            z: 150,
            level: 0,
        }
    );
    assert_eq!(request.radius, 2);
    accept_bank_walk(&mut slot, &actions[0], 1);

    input.here = Some(script::native::snapshot_source::TileInput {
        x: 150,
        z: 150,
        level: 0,
    });
    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1, "the arrived preset opens its live chest");
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::OpenBooth {
            x: 151,
            z: 150,
            level: 0,
            id: 4483,
            name: Some(name),
            action: Some(action),
        } if name == "Bank chest" && action == "Bank"
    ));
    assert_eq!(
        slot.probe("typeof globalThis.__ok").unwrap(),
        serde_json::json!("undefined")
    );
    accept_bank_interaction(&mut slot, &actions[0], 2, true);

    input.bank_open = true;
    input.bank_generation = 1;
    tick_bank_slot(&mut slot, &mut input, 3, 0, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("typeof globalThis.__ok").unwrap(),
        serde_json::json!("undefined"),
        "open without stock is not ready"
    );
    input.bank_loaded = true;
    tick_bank_slot(&mut slot, &mut input, 4, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__ok").unwrap(),
        serde_json::json!(true)
    );
    slot.stop();
}

#[test]
fn isolate_banking_bank_nearest_selects_an_off_scene_bank_before_opening_its_booth() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__banked = await Banking.bankNearest();
    }
}
"#;
    let bank_tile = api::snapshot::WorldTile {
        x: 299,
        z: 400,
        level: 0,
    };
    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank::new("Selected bank", bank_tile),
    ]));
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
    let mut input = base_snapshot();
    input.inv_size = 28;
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    let [pick] = actions.as_slice() else {
        panic!(
            "bankNearest must request native bank selection, got {} actions",
            actions.len()
        );
    };
    let script::native::HostEffect::BankPick(request) = &pick.effect else {
        panic!("bankNearest must request native bank selection");
    };
    assert_eq!(request.eligible.as_ref(), [0]);
    assert_eq!(
        request.from,
        api::snapshot::WorldTile {
            x: 100,
            z: 100,
            level: 0,
        }
    );
    assert_eq!(
        slot.probe("globalThis.__banked ?? null").unwrap(),
        serde_json::Value::Null,
        "bankNearest remains pending until the host returns its selected stand"
    );
    let authority = pick.authority();
    slot.slot.complete_native_bank_pick(
        &authority,
        script::native_bank::BankPickReceipt {
            request_id: pick.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: pick.run(),
                tick: 1,
                sequence: 1,
            },
            outcome: script::native_bank::BankPickOutcome::Selected(
                script::native_bank::SelectedBank {
                    bank_index: 0,
                    access_tile: bank_tile,
                    kind: script::native_bank::PickKind::Reachable,
                    access: Some(std::sync::Arc::new(script::native_bank::BankStandAccess {
                        bank: api::named_banks::NamedBank::new("Selected bank", bank_tile),
                        stand_tile: api::snapshot::WorldTile {
                            x: 300,
                            z: 400,
                            level: 0,
                        },
                        kind: script::native_bank::AccessKind::Booth,
                        stand_op: 2,
                        name: Some(std::sync::Arc::from("Bank booth")),
                        choose: None,
                    })),
                },
            ),
        },
    );

    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        actions.len(),
        1,
        "the selected bank requires an approach walk"
    );
    let script::native::HostEffect::Walk(request) = &actions[0].effect else {
        panic!("bankNearest must walk to the selected bank access tile");
    };
    assert_eq!(request.target, bank_tile);
    assert_eq!(request.radius, 4);
    accept_bank_walk(&mut slot, &actions[0], 2);

    let quick = ["Use-quickly".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 2213,
        name: Some("Bank booth"),
        x: 300,
        z: 400,
        level: 0,
        distance: 1,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &quick,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 300,
        nz: 400,
        shape: 10,
        angle: 0,
    }];
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 299,
        z: 400,
        level: 0,
    });
    input.locs = &locs;
    input.nearest_booth = Some(script::native::snapshot_source::NearestBoothInput {
        x: 300,
        z: 400,
        level: 0,
        id: 2213,
        name: "Bank booth",
        op: "Use-quickly",
    });
    tick_bank_slot(&mut slot, &mut input, 3, -1, -1, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(
        actions.len(),
        1,
        "the arrived bank selection opens the live booth"
    );
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::OpenBooth {
            x: 300,
            z: 400,
            level: 0,
            id: 2213,
            ..
        }
    ));
    accept_bank_interaction(&mut slot, &actions[0], 3, true);

    input.bank_open = true;
    input.bank_generation = 1;
    tick_bank_slot(&mut slot, &mut input, 4, 0, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__banked ?? null").unwrap(),
        serde_json::Value::Null,
        "open without loaded stock is not ready"
    );
    input.bank_loaded = true;
    tick_bank_slot(&mut slot, &mut input, 5, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__banked ?? null").unwrap(),
        serde_json::Value::Null,
        "bankNearest waits one frozen settle tick after the loaded bank",
    );
    tick_bank_slot(&mut slot, &mut input, 6, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__banked").unwrap(),
        serde_json::json!(true)
    );
    slot.stop();
}

#[test]
fn isolate_banking_bank_nearest_fails_closed_when_selection_has_no_candidate() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__bank_result = await Banking.bankNearest();
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 3200,
        z: 3200,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert!(
        slot.take_actions().is_empty(),
        "an empty bank catalogue must not start a selection or bank action"
    );
    assert_eq!(
        slot.probe("globalThis.__bank_result").unwrap(),
        serde_json::json!(false)
    );
    slot.stop();
}

/// `Banking.open` accepts `obstacles`: the native walk opens route doors
/// itself, so the call starts the open instead of refusing it.
#[test]
fn isolate_banking_open_accepts_obstacles_and_starts_the_open() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        try {
            globalThis.__opened = await Banking.open({ stand: {x:150,z:150,level:0}, obstacles: ['Door'] });
        } catch (error) {
            globalThis.__refused = String(error);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("typeof globalThis.__refused").unwrap(),
        serde_json::json!("undefined"),
        "obstacles no longer refuse"
    );
    slot.stop();
}

#[test]
fn isolate_bank_snapshot_wait_requires_new_items_not_just_a_reopened_session() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__generation = Bank.snapshotGeneration();
        globalThis.__after = await Bank.waitSnapshotAfter(globalThis.__generation, 5000);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 10, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__generation").unwrap(), serde_json::json!(10));
    assert_eq!(
        slot.probe("typeof globalThis.__after").unwrap(),
        serde_json::json!("undefined")
    );

    input.tick = 2;
    input.bank_generation = 9;
    snapshot.seed_tick(2);
    snapshot.seed_bank_observation(BANK_GAME_COMPONENT + 1, 10, Some(Vec::new()), Vec::new());
    snapshot.seed_side_modal(SIDE_ROOT);
    slot.tick(
        2,
        &input,
        &script::native::snapshot_source::NativeFactsInput {
            bank_snapshot_generation: Some(10),
            side_modal_id: Some(SIDE_ROOT),
            ..Default::default()
        },
        &snapshot,
    );
    assert_eq!(
        slot.probe("typeof globalThis.__after").unwrap(),
        serde_json::json!("undefined"),
        "a new bank session without a newer item packet cannot satisfy the wait"
    );

    input.tick = 3;
    snapshot.seed_tick(3);
    snapshot.seed_bank_observation(BANK_GAME_COMPONENT + 1, 11, Some(Vec::new()), Vec::new());
    slot.tick(
        3,
        &input,
        &script::native::snapshot_source::NativeFactsInput {
            bank_snapshot_generation: Some(11),
            side_modal_id: Some(SIDE_ROOT),
            ..Default::default()
        },
        &snapshot,
    );
    let logs = slot.slot.drain_logs();
    assert_eq!(
        slot.probe("globalThis.__after ?? null").unwrap(),
        serde_json::json!(true),
        "native bank generation: {:?}; loaded: {}; logs: {logs:?}",
        snapshot.bank_snapshot_generation(),
        snapshot.bank_loaded(),
    );
    slot.stop();
}

#[test]
fn isolate_banking_deposit_all_matching_bounds_duplicate_rows_to_one_request() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        Bank.depositAllMatching((name) => true);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let ops = deposit_ops();
    let bank_side = (0..27)
        .map(|slot| side_row(62, Some("Willow shortbow (u)"), 1, &ops, slot))
        .collect::<Vec<_>>();
    let pack = (0..27)
        .map(|slot| pack_row(62, Some("Willow shortbow (u)"), 1, slot))
        .collect::<Vec<_>>();
    input.bank_side = &bank_side;
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let (action_tick, actions) = (1..=3)
        .find_map(|tick| {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            let actions = slot.take_actions();
            (!actions.is_empty()).then_some((tick, actions))
        })
        .unwrap_or_else(|| {
            panic!(
                "the native predicate callback emits its matched deposit; error={:?}; logs={:?}",
                slot.slot.last_error().map(str::to_owned),
                slot.slot.drain_logs()
            )
        });
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 62,
            slot: 0,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], action_tick, true);
    input.inv = &[];
    tick_bank_slot(
        &mut slot,
        &mut input,
        action_tick + 1,
        1,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn isolate_bank_deposit_skips_side_only_stale_row() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        Bank.depositInventory();
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = deposit_ops();
    let bank_side = [side_row(526, Some("Bones"), 1, &ops, 0)];
    let mut input = base_snapshot();
    input.inv = &[];
    input.inv_size = 28;
    input.bank_side = &bank_side;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

/// `purgePackAtBank({ keep })` on an open, loaded bank resolves the kept
/// names (case-insensitive) to ids through the native keep deposit, presses
/// the other row by id with no script predicate, then closes the bank and
/// answers from the fresh pack. (The compat-only `Bank.depositAllExcept`
/// that used to reach this deposit is removed.)
#[test]
fn isolate_purge_pack_deposits_unkept_rows_then_closes() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let src = r#"
import { purgePackAtBank } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__purged = await purgePackAtBank({ keep: ['knife'] });
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let ops = deposit_ops();
    let bank_side = [
        side_row(946, Some("Knife"), 1, &ops, 0),
        side_row(526, Some("Bones"), 1, &ops, 1),
    ];
    let pack = [
        pack_row(946, Some("Knife"), 1, 0),
        pack_row(526, Some("Bones"), 1, 1),
    ];
    input.bank_side = &bank_side;
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let mut tick = 1;
    let mut actions = Vec::new();
    while actions.is_empty() && tick <= 6 {
        tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
        actions = slot.take_actions();
        tick += 1;
    }
    assert_eq!(actions.len(), 1, "one keep deposit");
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 526,
            slot: 1,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], tick - 1, true);
    let pack_after = [pack[0]];
    let side_after = [bank_side[0]];
    input.inv = &pack_after;
    input.bank_side = &side_after;
    let mut close = Vec::new();
    while close.is_empty() && tick <= 12 {
        tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
        close = slot.take_actions();
        tick += 1;
    }
    assert_eq!(close.len(), 1, "the purge closes the bank");
    assert!(matches!(
        bank_interaction(&close[0]),
        script::interact::InteractReq::Close
    ));
    accept_bank_interaction(&mut slot, &close[0], tick - 1, true);
    input.bank_open = false;
    input.bank_loaded = false;
    input.bank_side = &[];
    for _ in 0..4 {
        tick_bank_slot(&mut slot, &mut input, tick, -1, -1, &mut snapshot);
        tick += 1;
    }
    assert_eq!(slot.probe("__purged").unwrap(), serde_json::json!(true));
    slot.stop();
}

/// L-except's frozen half: `bankRules.depositAllExcept(keep)` is a
/// synchronous `(name) => boolean` matcher, not the host deposit. An empty
/// keep name does not keep `'Coins'`, an empty candidate is never
/// deposited, and a kept name matches case-insensitively.
#[test]
fn frozen_deposit_all_except_matcher_rejects_empty_candidates_not_empty_keeps() {
    let src = r#"
import { depositAllExcept } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__m = {
            emptyKeep: depositAllExcept([''])('Coins'),
            emptyCandidate: depositAllExcept([])(''),
            folded: depositAllExcept(['coins'])('Coins'),
            other: depositAllExcept(['coins'])('Bones'),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.probe("globalThis.__m").unwrap(),
        serde_json::json!({
            "emptyKeep": true,
            "emptyCandidate": false,
            "folded": false,
            "other": true,
        })
    );
    iso.join();
}

/// Frozen calls the deposit matcher and `countInInv` synchronously: a
/// promise they return is a value, never awaited. An async matcher is a
/// truthy Promise, so the first row is deposited; an async count compares
/// false with the target, so withdrawTo sends nothing.
#[test]
fn isolate_bank_sync_hooks_take_a_promise_as_a_value() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        Bank.depositAllMatching(async (name) => name === 'Coins');
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = deposit_ops();
    let bank_side = [
        side_row(526, Some("Bones"), 1, &ops, 0),
        side_row(995, Some("Coins"), 25, &ops, 1),
    ];
    let pack = [
        pack_row(526, Some("Bones"), 1, 0),
        pack_row(995, Some("Coins"), 25, 1),
    ];
    let mut input = base_snapshot();
    input.bank_side = &bank_side;
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let (action_tick, actions) = (1..=3)
        .find_map(|tick| {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            let actions = slot.take_actions();
            (!actions.is_empty()).then_some((tick, actions))
        })
        .expect("the Promise-valued matcher selects the first deposit row");
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 526,
            slot: 0,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], action_tick, true);
    input.inv = &[];
    tick_bank_slot(
        &mut slot,
        &mut input,
        action_tick + 1,
        2,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();

    let src = r#"
import { withdrawTo } from '../../api/thieving/stealRules.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await withdrawTo('Lobster', 22, async () => 2);
        globalThis.__done = true;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let ops = ["Withdraw-10".to_string(), "Withdraw-X".to_string()];
    let bank = [item_row(379, Some("Lobster"), 100, &ops, false, -1, 0)];
    let mut snap = base_snapshot();
    snap.bank = &bank;
    snap.bank_open = true;
    snap.bank_loaded = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(iso.probe("__done").unwrap(), true);
    assert!(
        iso.drain_interacts().is_empty(),
        "a Promise count is not below the target: nothing is withdrawn"
    );
    iso.join();
}

/// Frozen `closeBankAndConfirmCount` calls `count()` synchronously: a
/// resolved Promise is not a count, so the confirm keeps waiting where an
/// awaited 22 would have answered at once.
#[test]
fn isolate_close_confirm_count_promise_is_not_awaited() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { closeBankAndConfirmCount } from '../../api/thieving/stealRules.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__closed = await closeBankAndConfirmCount(22, () => Promise.resolve(22));
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::Close
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);

    input.bank_open = false;
    input.bank_loaded = false;
    input.bank_generation += 1;
    for tick in 2..=4 {
        tick_bank_slot(&mut slot, &mut input, tick, -1, -1, &mut snapshot);
    }
    assert_eq!(
        slot.probe("typeof __closed").unwrap(),
        serde_json::json!("undefined"),
        "a Promise count never reaches 22"
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

/// One press of the matched row by id, then the loop waits for that id to
/// leave the pack; a posted side holding only refused rows ends it with no
/// side-view wait.
#[test]
fn isolate_banking_deposit_waits_for_the_pressed_id_to_leave_the_pack() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Bank.depositAllMatching((name) => name === 'Bones');
        globalThis.__depositDone = true;
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = deposit_ops();
    let first = [
        side_row(526, Some("Bones"), 3, &ops, 0),
        side_row(995, Some("Coins"), 5, &ops, 1),
    ];
    let pack = [
        pack_row(526, Some("Bones"), 3, 0),
        pack_row(995, Some("Coins"), 5, 1),
    ];
    let mut input = base_snapshot();
    input.bank_side = &first;
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let (action_tick, actions) = (1..=3)
        .find_map(|tick| {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            let actions = slot.take_actions();
            (!actions.is_empty()).then_some((tick, actions))
        })
        .expect("the native matcher emits the matching deposit");
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 526,
            slot: 0,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], action_tick, true);
    assert_eq!(
        slot.probe("typeof globalThis.__depositDone").unwrap(),
        serde_json::json!("undefined"),
        "the helper stays parked until the pressed id leaves the pack"
    );

    let rest_side = [side_row(995, Some("Coins"), 5, &ops, 1)];
    let rest_pack = [pack_row(995, Some("Coins"), 5, 1)];
    input.bank_side = &rest_side;
    input.inv = &rest_pack;
    tick_bank_slot(
        &mut slot,
        &mut input,
        action_tick + 1,
        2,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert_eq!(
        slot.probe("__depositDone").unwrap(),
        serde_json::json!(true)
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn isolate_common_bank_loot_uses_rust_predicate_and_preserves_short_circuit() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
import { COMMON_BANK_LOOT, RANDOM_EVENT_CASKET_ID, matchesCommonBankLoot, depositMatcher, isDisposableGatherJunk, shouldBankNow } from '../../api/bank/Banking.js';
import { isDisposableGatherJunk as bankRulesDisposable, shouldBankNow as bankRulesShouldBankNow } from '../../api/bank/bankRules.js';
import { shouldBankNow as publicShouldBankNow } from '@rs2b0t/api';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        let calls = 0;
        const ownTrue = depositMatcher(() => { calls += 1; return true; }, true);
        const ownFalse = depositMatcher(() => { calls += 1; return false; }, false);
        const includeCommon = depositMatcher(() => false, true);
        let undefined_state_throws = false;
        try {
            shouldBankNow('items', undefined);
        } catch (error) {
            undefined_state_throws = error instanceof TypeError;
        }
        globalThis.__common = {
            names: COMMON_BANK_LOOT.slice(),
            sapphire: matchesCommonBankLoot('Uncut sapphire'),
            casket: matchesCommonBankLoot('', RANDOM_EVENT_CASKET_ID),
            negative: matchesCommonBankLoot('Rune scimitar', 1333),
            own: ownTrue('Rune scimitar', 1333),
            excluded: ownFalse('Uncut ruby', 1621),
            included: includeCommon('Uncut ruby', 1621),
            disposableCasket: isDisposableGatherJunk('Mystery box', RANDOM_EVENT_CASKET_ID),
            disposableFlier: bankRulesDisposable('  fLiEr  ', -1),
            disposablePie: isDisposableGatherJunk('Half a redberry pie'),
            disposableTool: bankRulesDisposable('Rune axe', -1),
            bankAtItems: shouldBankNow('items', {
                lootCount: 15, itemsThreshold: 15, minutesSinceLastBank: 0, minutesThreshold: 10,
            }),
            bankNoLoot: bankRulesShouldBankNow('time', {
                lootCount: 0, itemsThreshold: 15, minutesSinceLastBank: 10, minutesThreshold: 10,
            }),
            publicBankEither: publicShouldBankNow('either', {
                lootCount: 1, itemsThreshold: 15, minutesSinceLastBank: 10, minutesThreshold: 10,
            }),
            bankMissingThresholds: shouldBankNow('items', { lootCount: 5 }),
            bankStringCount: shouldBankNow('items', {
                lootCount: '20', itemsThreshold: 15, minutesSinceLastBank: 0, minutesThreshold: 10,
            }),
            bankLabelFalse: shouldBankNow('Loot count', {
                lootCount: 20, itemsThreshold: 15, minutesSinceLastBank: 0, minutesThreshold: 10,
            }),
            undefinedStateThrows: undefined_state_throws,
            calls,
        };
        Bank.depositAllMatching(depositMatcher(() => false, true));
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = deposit_ops();
    let bank_side = [side_row(405, Some("Mystery box"), 1, &ops, 0)];
    let pack = [pack_row(405, Some("Mystery box"), 1, 0)];
    let mut input = base_snapshot();
    input.bank_side = &bank_side;
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let (action_tick, actions) = (1..=3)
        .find_map(|tick| {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            let actions = slot.take_actions();
            (!actions.is_empty()).then_some((tick, actions))
        })
        .expect("the observed casket id reaches the native common-loot predicate");
    let value: serde_json::Value = slot.probe("globalThis.__common").unwrap();
    assert_eq!(
        value["names"],
        serde_json::json!(api::content::COMMON_BANK_LOOT)
    );
    assert_eq!(value["sapphire"], true);
    assert_eq!(value["casket"], true);
    assert_eq!(value["negative"], false);
    assert_eq!(value["own"], true);
    assert_eq!(value["excluded"], false);
    assert_eq!(value["included"], true);
    assert_eq!(value["disposableCasket"], true);
    assert_eq!(value["disposableFlier"], true);
    assert_eq!(value["disposablePie"], true);
    assert_eq!(value["disposableTool"], false);
    assert_eq!(value["bankAtItems"], true);
    assert_eq!(value["bankNoLoot"], false);
    assert_eq!(value["publicBankEither"], true);

    assert_eq!(value["bankMissingThresholds"], false);
    assert_eq!(value["bankStringCount"], true);
    assert_eq!(value["bankLabelFalse"], false);
    assert_eq!(value["undefinedStateThrows"], true);
    assert_eq!(
        value["calls"], 2,
        "own=true short-circuits the Rust common arm"
    );
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 405,
            slot: 0,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], action_tick, true);
    input.inv = &[];
    tick_bank_slot(
        &mut slot,
        &mut input,
        action_tick + 1,
        2,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

/// `bankPace(log)` logs once, starts one native wait and settles on a later
/// observed tick of the same session (the exact one-tick rule is the native
/// `compat_v1_bank__bankpace__contract`). `bankPaceTicks` is no longer
/// exported (`compat_v1_bank__bankpaceticks__removed`).
#[test]
fn isolate_bank_pace_logs_and_settles_on_a_later_observed_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let src = r#"
import { bankPace } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__logs = [];
        try {
            const value = await bankPace((message) => globalThis.__logs.push(message));
            globalThis.__paced = value === undefined;
        } catch (error) {
            globalThis.__paced = String(error);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("__logs").unwrap(),
        serde_json::json!(["bank: pause 1t"])
    );
    assert_eq!(
        slot.probe("globalThis.__paced ?? 'pending'").unwrap(),
        serde_json::json!("pending"),
        "the pause never settles on the tick that started it"
    );
    for tick in 2..=5 {
        tick_bank_slot(&mut slot, &mut input, tick, -1, -1, &mut snapshot);
    }
    assert_eq!(
        slot.probe("globalThis.__paced ?? 'pending'").unwrap(),
        serde_json::json!(true)
    );
    assert!(slot.take_actions().is_empty(), "a pause sends nothing");
    slot.stop();
}

/// `sortBank` on an open bank whose 200 rows the planner cannot categorize:
/// the result reaches the script with every unmatched id, past the seat
/// channel's 128-entry array limit.
#[test]
fn isolate_sort_bank_returns_more_unmatched_ids_than_one_channel_array() {
    if !api::test_support::game_data_available() {
        return;
    }
    let src = r#"
import { sortBank } from '../../api/bank/bankSort.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        try {
            globalThis.__sorted = await sortBank();
        } catch (error) {
            globalThis.__sorted = String(error);
        }
    }
}
"#;
    let names: Vec<String> = (0..200)
        .map(|index| format!("Mystery {index:03}"))
        .collect();
    let rows: Vec<_> = names
        .iter()
        .enumerate()
        .map(
            |(slot, name)| script::native::snapshot_source::ItemRowInput {
                slot: slot as i32,
                ..item_row(
                    40_000 + slot as i32,
                    Some(name.as_str()),
                    1,
                    &[],
                    false,
                    -1,
                    BANK_GAME_COMPONENT,
                )
            },
        )
        .collect();
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank = &rows;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let mut actions = 0;
    for tick in 1..=12 {
        tick_bank_slot(&mut slot, &mut input, tick, 1, -1, &mut snapshot);
        actions += slot.take_actions().len();
    }
    let sorted = slot.probe("globalThis.__sorted ?? 'pending'").unwrap();
    assert_eq!(
        sorted["reason"], "sorted",
        "{sorted}; {actions} host actions"
    );
    let unmatched = sorted["unmatched"].as_array().expect("one flat array");
    assert_eq!(unmatched.len(), 200, "{sorted}");
    assert!(unmatched
        .iter()
        .zip(40_000..)
        .all(|(id, want)| id.as_f64() == Some(f64::from(want))));
    slot.stop();
}

#[test]
fn isolate_wait_bank_ready_adapts_existing_bank_wait() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
import { waitBankReady } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__closed === undefined) {
            globalThis.__closed = await waitBankReady();
            return;
        }
        if (globalThis.__closedDuringWait === undefined) {
            globalThis.__closedDuringWait = await waitBankReady();
            return;
        }
        if (globalThis.__neverArrived === undefined) {
            globalThis.__readyBeforeTimeout = Bank.ready();
            globalThis.__neverArrived = await Bank.waitReady(1000, (message) => {
                globalThis.__waitLog = message;
            });
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();

    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(slot.probe("__closed").unwrap(), serde_json::json!(false));

    input.bank_open = true;
    tick_bank_slot(&mut slot, &mut input, 2, -1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("typeof globalThis.__closedDuringWait").unwrap(),
        serde_json::json!("undefined"),
        "an open bank without its item list keeps the native wait pending"
    );

    input.bank_open = false;
    tick_bank_slot(&mut slot, &mut input, 3, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("__closedDuringWait").unwrap(),
        serde_json::json!(false)
    );

    input.bank_open = true;
    tick_bank_slot(&mut slot, &mut input, 4, -1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__readyBeforeTimeout").unwrap(),
        serde_json::json!(false)
    );
    assert_eq!(
        slot.probe("typeof globalThis.__neverArrived").unwrap(),
        serde_json::json!("undefined")
    );

    thread::sleep(Duration::from_millis(1002));
    tick_bank_slot(&mut slot, &mut input, 5, -1, SIDE_ROOT, &mut snapshot);
    tick_bank_slot(&mut slot, &mut input, 6, -1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__neverArrived").unwrap(),
        serde_json::json!(false)
    );
    assert_eq!(
        slot.probe("__waitLog").unwrap(),
        serde_json::json!("bank: opened but the item list never arrived")
    );
    slot.stop();
}

/// A row without a Withdraw-X op answers frozen `false` (`Bank.ts`
/// 222-225) and sends nothing, and the empty posted ops stay empty.
#[test]
fn isolate_bank_items_do_not_invent_ops_and_withdraw_x_answers_false() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ops = Bank.items()[0].ops;
        globalThis.__ok = await Bank.withdrawX('Bones', 25);
        globalThis.__absent = await Bank.withdrawX('Feather', 25);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let bank = [nc(Some("Bones"), 40)];
    input.bank = &bank;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__ops").unwrap(), serde_json::json!([]));
    assert_eq!(slot.probe("__ok").unwrap(), serde_json::json!(false));
    assert_eq!(slot.probe("__absent").unwrap(), serde_json::json!(false));
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn isolate_bank_withdraw_x_queues_one_host_owned_continuation() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Bank.withdrawX('Bones', 25);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = ["Withdraw 1".into(), "Withdraw-X".into()];
    let bank = [item_row(526, Some("Bones"), 40, &ops, false, -1, 0)];
    let mut input = base_snapshot();
    input.bank = &bank;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::WithdrawX {
            name,
            count: 25,
            bank_item_id: 526,
            lands_as_id: 526,
            action,
            bank_generation,
        } if name == "Bones"
            && action == "Withdraw-X"
            && *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);

    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert!(slot.take_actions().is_empty());
    input.count_dialog_open = true;
    tick_bank_slot(&mut slot, &mut input, 3, 1, SIDE_ROOT, &mut snapshot);
    assert!(
        slot.take_actions().is_empty(),
        "the native seat never owns or sends the count dialog answer"
    );
    tick_bank_slot(&mut slot, &mut input, 4, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("typeof globalThis.__ok").unwrap(),
        serde_json::json!("undefined")
    );
    let inv = [item_row(526, Some("Bones"), 25, &[], false, -1, 0)];
    input.inv = &inv;
    tick_bank_slot(&mut slot, &mut input, 5, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__ok").unwrap(), serde_json::json!(true));
    slot.stop();
}

/// Frozen `withdrawTo`: Withdraw-X for a need above 10, a failed X falls
/// back to the labelled 10, and the result is the caller count's gain; the
/// caller's `count` is called, not `Inventory.count`.
/// `closeBankAndConfirmCount` closes, then confirms with the caller count.
#[test]
fn isolate_withdraw_to_falls_back_and_counts_with_the_callers_count() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { withdrawTo, closeBankAndConfirmCount } from '../../api/thieving/stealRules.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__counts = 0;
        const count = () => { globalThis.__counts += 1; return globalThis.__food; };
        globalThis.__food = 2;
        globalThis.__got = await withdrawTo('Lobster', 22, count);
        globalThis.__closed = await closeBankAndConfirmCount(22, count);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = [
        "Withdraw-1".into(),
        "Withdraw-5".into(),
        "Withdraw-10".into(),
        "Withdraw-X".into(),
    ];
    let bank = [item_row(379, Some("Lobster"), 100, &ops, false, -1, 0)];
    let inv = [item_row(379, Some("Lobster"), 2, &[], false, -1, 0)];
    let mut input = base_snapshot();
    input.bank = &bank;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    input.inv = &inv;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::WithdrawX {
            name,
            count: 20,
            bank_item_id: 379,
            lands_as_id: 379,
            action,
            ..
        } if name == "Lobster" && action == "Withdraw-X"
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, false);

    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::Withdraw { name, action }
            if name == "Lobster" && action == "Withdraw-10"
    ));
    accept_bank_interaction(&mut slot, &actions[0], 2, true);

    slot.probe("globalThis.__food = 12").unwrap();
    tick_bank_slot(&mut slot, &mut input, 3, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::Withdraw { name, action }
            if name == "Lobster" && action == "Withdraw-10"
    ));
    accept_bank_interaction(&mut slot, &actions[0], 3, true);

    slot.probe("globalThis.__food = 22").unwrap();
    tick_bank_slot(&mut slot, &mut input, 4, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__got").unwrap(), serde_json::json!(20));
    assert!(slot.probe("__counts").unwrap().as_i64().unwrap() >= 6);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::Close
    ));
    accept_bank_interaction(&mut slot, &actions[0], 4, true);

    input.bank_open = false;
    input.bank_loaded = false;
    input.bank_generation += 1;
    tick_bank_slot(&mut slot, &mut input, 5, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("typeof __closed").unwrap(),
        serde_json::json!("undefined"),
        "the frozen confirm waits one observed tick after the bank actually closes",
    );
    tick_bank_slot(&mut slot, &mut input, 6, -1, -1, &mut snapshot);
    assert_eq!(slot.probe("__closed").unwrap(), serde_json::json!(true));
    slot.stop();
}

#[test]
fn isolate_bank_withdraw_x_zero_is_success_without_a_request() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__by_name = await Bank.withdrawX('Absent', 0);
        globalThis.__by_id = await Bank.withdrawXById(999, -1, 1000);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(slot.probe("__by_name").unwrap(), serde_json::json!(true));
    assert_eq!(slot.probe("__by_id").unwrap(), serde_json::json!(true));
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

/// `withdrawLoad` selects a numeric item ID through its Rust family: one exact
/// Withdraw-All press on the matching row (no host-owned load result), true
/// once the posted pack grew in the same bank session; a reopened session
/// settles it false.
#[test]
fn isolate_bank_withdraw_load_by_numeric_id_keeps_item_updates_but_rejects_reopened_sessions() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Bank.withdrawLoad(1515);
    }
}
"#;
    let ops = [
        "Withdraw-1",
        "Withdraw-5",
        "Withdraw-10",
        "Withdraw-All",
        "Withdraw-X",
    ]
    .map(String::from);
    let bank = [script::native::snapshot_source::ItemRowInput {
        slot: 3,
        ..item_row(1515, Some("Yew logs"), 80, &ops, false, -1, 601)
    }];
    let bank_after = [script::native::snapshot_source::ItemRowInput {
        slot: 3,
        ..item_row(1515, Some("Yew logs"), 52, &ops, false, -1, 601)
    }];
    let filled: Vec<_> = (0..28)
        .map(|slot| pack_row(1515, Some("Yew logs"), 1, slot))
        .collect();
    for reopened in [false, true] {
        let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
        let mut input = base_snapshot();
        input.inv_size = 28;
        input.bank = &bank;
        input.bank_open = true;
        input.bank_loaded = true;
        input.bank_generation = 12;
        let mut snapshot = api::snapshot::GameSnapshot::new();
        tick_bank_slot(&mut slot, &mut input, 1, 40, SIDE_ROOT, &mut snapshot);
        assert_eq!(
            slot.probe("typeof globalThis.__ok").unwrap(),
            serde_json::json!("undefined")
        );
        let actions = slot.take_actions();
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            bank_interaction(&actions[0]),
            script::interact::InteractReq::InvButton {
                id: 1515,
                slot: 3,
                component: 601,
                operation: 4,
                bank_generation,
            } if *bank_generation == snapshot.bank_session_generation()
        ));
        accept_bank_interaction(&mut slot, &actions[0], 1, true);

        input.bank = &bank_after;
        input.inv = &filled;
        input.bank_generation = if reopened { 14 } else { 12 };
        if reopened {
            tick_bank_slot_with_component(
                &mut slot,
                &mut input,
                2,
                41,
                SIDE_ROOT,
                BANK_GAME_COMPONENT + 1,
                &mut snapshot,
            );
        } else {
            tick_bank_slot(&mut slot, &mut input, 2, 41, SIDE_ROOT, &mut snapshot);
        }
        assert_eq!(
            slot.probe("__ok").unwrap(),
            serde_json::json!(!reopened),
            "pack growth resolves only in the original bank session"
        );
        assert!(slot.take_actions().is_empty());
        slot.stop();
    }
}

#[test]
fn isolate_bank_withdraw_load_handles_stale_and_full_snapshots_without_requests() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Bank.withdrawLoad('Yew logs');
    }
}
"#;
    let bank = [nc(Some("Yew logs"), 80)];

    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut stale = base_snapshot();
    stale.bank = &bank;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut stale, 1, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__ok").unwrap(),
        serde_json::json!(false)
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();

    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let inv = [nc(Some("Knife"), 1)];
    let mut full = base_snapshot();
    full.inv = &inv;
    full.inv_size = 1;
    full.bank = &bank;
    full.bank_open = true;
    full.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut full, 1, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("globalThis.__ok").unwrap(),
        serde_json::json!(true)
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn isolate_bank_withdraw_x_by_id_carries_noted_destination_and_fixed_op() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Bank.withdrawXById(100, 5, 101);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = ["Withdraw 5".into(), "Withdraw X".into()];
    let bank = [item_row(100, Some("Rune item"), 20, &ops, false, 101, 0)];
    let mut input = base_snapshot();
    input.bank = &bank;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 9;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::WithdrawX {
            name,
            count: 5,
            bank_item_id: 100,
            lands_as_id: 101,
            action,
            bank_generation,
        } if name == "Rune item"
            && action == "Withdraw 5"
            && *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    let inv = [pack_row(101, Some("Rune item"), 5, 0)];
    input.inv = &inv;
    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__ok").unwrap(), serde_json::json!(true));
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn isolate_bank_withdraw_x_never_answers_after_bank_session_changes() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = await Bank.withdrawX('Bones', 25);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = ["Withdraw-X".into()];
    let bank = [item_row(526, Some("Bones"), 40, &ops, false, -1, 0)];
    let mut input = base_snapshot();
    input.bank = &bank;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    accept_bank_interaction(&mut slot, &actions[0], 1, true);

    input.bank_open = false;
    input.bank_loaded = false;
    input.bank_generation = 8;
    input.count_dialog_open = true;
    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    assert!(slot.take_actions().is_empty());
    assert_eq!(slot.probe("__ok").unwrap(), serde_json::json!(false));
    slot.stop();
}

/// `Bank.close()` through its Rust family: one Close, then true only once
/// the bank is shut, its old side root released and the session
/// generation acknowledged. An explicit `timeoutMs` reaches Rust as the
/// bound: `close(0)` on a bank that stays open is false.
#[test]
fn isolate_bank_close_waits_until_posted_shut() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = null;
        globalThis.__ok = await Bank.close();
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 3;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::Close
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    assert_eq!(slot.probe("__ok").unwrap(), serde_json::Value::Null);

    input.bank_open = false;
    input.bank_loaded = false;
    input.bank_generation = 4;
    tick_bank_slot(&mut slot, &mut input, 2, -1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__ok").unwrap(),
        serde_json::Value::Null,
        "main shut with the old side root up is not closed"
    );
    tick_bank_slot(&mut slot, &mut input, 3, -1, -1, &mut snapshot);
    assert_eq!(
        slot.probe("__ok").unwrap(),
        serde_json::json!(true),
        "close resolves after the posted bank shuts and releases its side root"
    );
    slot.stop();

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = null;
        globalThis.__ok = await Bank.close(0);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::Close
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__ok").unwrap(),
        serde_json::json!(false),
        "the caller's zero bound, not Rust's default, expires close"
    );
    slot.stop();
}

// A nameless bank-side row (a cache-miss name) is still an item taking a
// slot: the matcher decides and the press names its id, slot and
// component, never a name. A missing member still throws.
#[test]
fn isolate_banking_deposit_presses_nameless_rows_by_id_and_missing_members_throw() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        Bank.depositAllMatching(() => true);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let ops = deposit_ops();
    let bank_side = [side_row(4242, None, 3, &ops, 0)];
    let pack = [pack_row(4242, None, 3, 0)];
    input.bank_side = &bank_side;
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let (action_tick, actions) = (1..=3)
        .find_map(|tick| {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            let actions = slot.take_actions();
            (!actions.is_empty()).then_some((tick, actions))
        })
        .expect("the native matcher presses the nameless row");
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 4242,
            slot: 0,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], action_tick, true);
    input.inv = &[];
    tick_bank_slot(
        &mut slot,
        &mut input,
        action_tick + 1,
        2,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();

    let src = "import { Banking } from '../../api/bank/Banking.js'; export default class T extends LoopingBot { loop() { Banking.close(); } }";
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot"); // round-trip: the tick finished first
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("not impl") && l.contains("Banking.close")),
        "missing Banking member throws: {logs:?}"
    );
    iso.join();
}

// Task 9 — kernel facades read posted snapshot rows and queue interact ops.
#[test]
fn kernel_facade_npcs_nearest_reads_posted_snapshot() {
    let src = r#"
import { Npcs } from '../../api/npcs/Npcs.js';
export default class T extends LoopingBot {
    loop() {
        const nearest = Npcs.nearest(2);
        globalThis.__probe = nearest.map(n => ({ name: n.name, distance: n.distance() }));
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let attack = ["Attack".to_string()];
    let npcs = [
        script::native::snapshot_source::SceneEntityInput {
            index: 1,
            id: 41,
            name: Some("Chicken"),
            x: 3220,
            z: 3220,
            level: 0,
            distance: 5,
            health: 3,
            max_health: 3,
            in_combat: false,
            animating: false,
            animation: -1,
            actions: &attack,
            reachable: false,
            reachable_adj: false,
            combat_level: 0,
            target_kind: 0,
            target_index: -1,
            size: 1,
            nx: 3217,
            nz: 3222,
            shape: 0,
            angle: 0,
        },
        script::native::snapshot_source::SceneEntityInput {
            index: 2,
            id: 41,
            name: Some("Chicken"),
            x: 3221,
            z: 3220,
            level: 0,
            distance: 2,
            health: 3,
            max_health: 3,
            in_combat: false,
            animating: false,
            animation: -1,
            actions: &attack,
            reachable: false,
            reachable_adj: false,
            combat_level: 0,
            target_kind: 0,
            target_index: -1,
            size: 1,
            nx: 3220,
            nz: 3222,
            shape: 0,
            angle: 0,
        },
    ];
    let mut snap = ready_snapshot();
    snap.npcs = &npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value,
        serde_json::json!([
            { "name": "Chicken", "distance": 2 },
            { "name": "Chicken", "distance": 5 }
        ]),
        "Npcs.nearest ranks network tiles while distance() keeps the posted scalar"
    );
    iso.join();
}

#[test]
fn kernel_facade_game_cast_on_item_queues_use_widget_on() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    async loop() {
        const item = Inventory.first('Steel platebody');
        globalThis.__probe = await Game.castOnItem('High level alchemy', item);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [nc(Some("Steel platebody"), 1)];
    let spells = [script::native::snapshot_source::CombatStyleInput {
        mode: 0,
        label: "High level alchemy",
        component_id: 1234,
    }];
    snap.inv = &inv;
    snap.combat_styles = &[];
    snap.spell_buttons = &spells;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__probe");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::UseWidgetOn {
            component_id: 1234,
            kind: "held".into(),
            target_name: Some("Steel platebody".into()),
            x: 0,
            z: 0,
            level: 0,
            index: None,
            target_id: None,
            target_item_id: None,
            target_item_slot: None,
        }],
        "Game.castOnItem queues use-widget-on from posted spell label"
    );
    iso.join();
}

#[test]
fn kernel_facade_chat_dialog_continue_queues_continue_op() {
    let src = r#"
import { ChatDialog } from '../../api/ui/dialogue/ChatDialog.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__probe = await ChatDialog.continue();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.chat_open = true;
    snap.chat_continue = true;
    snap.chat_modal_id = 4882;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__probe");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::ContinueDialog { component_id: None }],
        "ChatDialog.continue queues the continue interact op"
    );
    iso.join();
}

// Task 9 fix — Row FB has name+count only; countById cannot observe ids.
#[test]
fn kernel_facade_inventory_count_by_id_throws_not_impl() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        Inventory.countById(526);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [nc(Some("Bones"), 5)];
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("not impl") && l.contains("Inventory.countById")),
        "countById must throw not impl until ids exist: {logs:?}"
    );
    iso.join();
}

// Task 9 fix — item.useOn derives interact kind from the target entity type.
#[test]
fn kernel_facade_inventory_use_on_loc_queues_loc_kind() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
import { Locs } from '../../api/locs/Locs.js';
export default class T extends LoopingBot {
    loop() {
        const item = Inventory.first('Knife');
        const loc = Locs.query().nearest();
        globalThis.__probe = item ? item.useOn(loc) : false;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let use_actions = ["Use".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 873,
        name: Some("Tree"),
        x: 3220,
        z: 3220,
        level: 0,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &use_actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let mut snap = base_snapshot();
    let inv = [script::native::snapshot_source::ItemRowInput {
        name: Some("Knife"),
        count: 1,
        id: 946,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: 500,
        slot: 7,
    }];
    snap.inv = &inv;
    snap.locs = &locs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, true, "useOn accepts a loc target");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::UseOn {
            name: "Knife".into(),
            kind: "loc".into(),
            target_name: Some("Tree".into()),
            x: 3220,
            z: 3220,
            level: 0,
            index: None,
            source_item_id: Some(946),
            source_item_slot: Some(7),
            target_item_id: None,
            target_item_slot: None,
        }],
        "useOn on a loc must not hardcode kind npc"
    );
    iso.join();
}

#[test]
fn inventory_use_on_preserves_selected_source_and_target_identity() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        const items = Inventory.items();
        globalThis.__probe = items[1].useOn(items[0]);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let inv = [
        script::native::snapshot_source::ItemRowInput {
            name: Some("Willow shortbow"),
            count: 1,
            id: 849,
            ops: &[],
            noted: false,
            cert: -1,
            component_id: 500,
            slot: 0,
        },
        script::native::snapshot_source::ItemRowInput {
            name: Some("Willow shortbow"),
            count: 1,
            id: 60,
            ops: &[],
            noted: false,
            cert: -1,
            component_id: 500,
            slot: 4,
        },
    ];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__probe").unwrap(), true);
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::UseOn {
            name: "Willow shortbow".into(),
            kind: "inv".into(),
            target_name: Some("Willow shortbow".into()),
            x: 0,
            z: 0,
            level: 0,
            index: None,
            source_item_id: Some(60),
            source_item_slot: Some(4),
            target_item_id: Some(849),
            target_item_slot: Some(0),
        }],
    );
    iso.join();
}

#[test]
fn kernel_facade_gold_import_paths_resolve() {
    let src = r#"
import Tile from '../../geometry/Tile.js';
import { Npcs } from '../../api/npcs/Npcs.js';
import { Locs } from '../../api/locs/Locs.js';
import { Players } from '../../api/players/Players.js';
import { GroundItems } from '../../api/grounditems/GroundItems.js';
import { Equipment } from '../../api/equipment/Equipment.js';
import { ContinueDialog } from '../../api/tasks/ContinueDialog.js';
import { Traversal } from '../../api/walking/Traversal.js';
import { Reach } from '../../api/walking/Reach.js';
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
import { openOp } from '../../event/webwalk/walkOpening.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            tile: Tile.from({ x: 1, z: 2, level: 0 }).toString(),
            npcs: typeof Npcs.nearest,
            locs: typeof Locs.query,
            players: typeof Players.query,
            ground: typeof GroundItems.query,
            equip: typeof Equipment.contains,
            task: typeof ContinueDialog,
            walk: typeof Traversal.walkResilient,
            reach: typeof Reach.entityOp,
            reachability: typeof Reachability.canReach,
            openOp: typeof openOp,
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["tile"], "(1, 2, 0)");
    assert_eq!(value["npcs"], "function");
    assert_eq!(value["locs"], "function");
    assert_eq!(value["players"], "function");
    assert_eq!(value["ground"], "function");
    assert_eq!(value["equip"], "function");
    assert_eq!(value["task"], "function");
    assert_eq!(value["walk"], "function");
    assert_eq!(value["reach"], "function");
    assert_eq!(value["reachability"], "function");
    assert_eq!(value["openOp"], "function");
    iso.join();
}

fn nearest_bank_isolate() -> LoadIsolate {
    use api::named_banks::{NamedBank, NamedBankFacts};
    use api::snapshot::WorldTile;
    LoadIsolate::spawn_with_content(
        r#"
import { nearestBank } from '../../api/bank/BankLocations.js';
import {
    nearestUsableBank as moduleNearestUsableBank,
    approachOf,
    BANK_LOCATIONS,
    nearestBanks,
} from '../../api/bank/BankLocations.js';
import { nearestUsableBank as publicNearestUsableBank } from '@rs2b0t/api';
globalThis.pick = origin => nearestBank(origin)?.name ?? null;
globalThis.nearestPick = nearestBank;
globalThis.bankCatalog = BANK_LOCATIONS;
globalThis.rankedBankPick = nearestBanks;
globalThis.moduleUsablePick = (origin, usable) => moduleNearestUsableBank(origin, usable);
globalThis.publicUsablePick = (origin, usable) => publicNearestUsableBank(origin, usable);
globalThis.approachPick = bank => approachOf(bank);
export default class T extends LoopingBot { loop() {} }
"#
        .to_string(),
        LoadShape::CompatClass,
        vec![],
        None,
        std::sync::Arc::new(NamedBankFacts::from_banks(vec![
            NamedBank::new(
                "West",
                WorldTile {
                    x: 100,
                    z: 100,
                    level: 0,
                },
            ),
            NamedBank::new(
                "East",
                WorldTile {
                    x: 120,
                    z: 100,
                    level: 0,
                },
            ),
        ])),
    )
    .expect("spawn nearest-bank facade isolate")
}

#[test]
fn isolate_nearest_bank_uses_the_supplied_origin_not_the_player_or_scene_booth() {
    let iso = nearest_bank_isolate();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    snap.nearest_booth = Some(nearest_booth_input(101, 100, 0, "Bank booth"));
    post_snapshot_input(&iso, &snap);
    assert_eq!(iso.probe("pick({x:119,z:100,level:0})").unwrap(), "East");
    assert_eq!(iso.probe("pick({x:101,z:100,level:0})").unwrap(), "West");
    iso.join();
}

#[test]
fn isolate_nearest_bank_air_order_ignores_plane_and_keeps_catalog_ties_without_scene_booths() {
    let iso = nearest_bank_isolate();
    post_snapshot_input(&iso, &base_snapshot());
    assert_eq!(iso.probe("pick({x:110,z:100,level:3})").unwrap(), "West");
    assert_eq!(iso.probe("pick({x:111,z:100,level:3})").unwrap(), "East");
    iso.join();
}

#[test]
fn isolate_nearest_bank_requires_an_origin_even_when_player_and_booth_are_known() {
    let iso = nearest_bank_isolate();
    let mut snap = base_snapshot();
    snap.nearest_booth = Some(nearest_booth_input(100, 100, 0, "Bank booth"));
    post_snapshot_input(&iso, &snap);
    assert_eq!(
        iso.probe("(() => { try { pick(); return false; } catch (_) { return true; } })()")
            .unwrap(),
        true
    );
    iso.join();
}
#[test]
fn isolate_root_nearest_usable_bank_matches_module_and_preserves_predicate_order_and_throw() {
    let iso = nearest_bank_isolate();
    post_snapshot_input(&iso, &base_snapshot());
    let result: serde_json::Value = iso
        .probe(
            r#"(() => {
                const origin = { x: 101, z: 100, level: 0 };
                const publicOrder = [];
                const moduleOrder = [];
                const publicPredicateTiles = [];
                const publicBank = publicUsablePick(origin, bank => {
                    publicOrder.push(bank.name);
                    publicPredicateTiles.push(bank.tile.toString());
                    return bank.name === 'East';
                });
                const moduleBank = moduleUsablePick(origin, bank => {
                    moduleOrder.push(bank.name);
                    return bank.name === 'East';
                });
                const nearest = nearestPick(origin);
                const catalogTile = bankCatalog[0].tile.toString();
                const rankedTiles = rankedBankPick(origin).map(bank => bank.tile.toString());
                const sentinel = {};
                let sameThrownValue = false;
                try {
                    publicUsablePick(origin, () => { throw sentinel; });
                } catch (error) {
                    sameThrownValue = error === sentinel;
                }
                return {
                    publicName: publicBank?.name,
                    moduleName: moduleBank?.name,
                    publicTile: publicBank?.tile.toString(),
                    moduleTile: moduleBank?.tile.toString(),
                    nearestTile: nearest?.tile.toString(),
                    catalogTile,
                    rankedTiles,
                    publicOrder,
                    moduleOrder,
                    publicPredicateTiles,
                    sameThrownValue,
                };
            })()"#,
        )
        .unwrap();
    assert_eq!(result["publicName"], "East");
    assert_eq!(result["moduleName"], "East");
    assert_eq!(result["publicTile"], "(120, 100, 0)");
    assert_eq!(result["moduleTile"], "(120, 100, 0)");
    assert_eq!(result["nearestTile"], "(100, 100, 0)");
    assert_eq!(result["catalogTile"], "(100, 100, 0)");
    assert_eq!(
        result["rankedTiles"],
        serde_json::json!(["(100, 100, 0)", "(120, 100, 0)"])
    );
    assert_eq!(result["publicOrder"], serde_json::json!(["West", "East"]));
    assert_eq!(result["moduleOrder"], serde_json::json!(["West", "East"]));
    assert_eq!(
        result["publicPredicateTiles"],
        serde_json::json!(["(100, 100, 0)", "(120, 100, 0)"])
    );
    assert_eq!(result["sameThrownValue"], true);
    iso.join();
}
#[test]
fn isolate_approach_of_preserves_value_identity_nullish_fallback_and_throws() {
    let iso = nearest_bank_isolate();
    post_snapshot_input(&iso, &base_snapshot());
    let result: serde_json::Value = iso
        .probe(
            r#"(() => {
                const explicit = {};
                const fallback = {};
                const explicitIdentity =
                    approachPick({ approach: explicit, tile: fallback }) === explicit;
                const nullFallback =
                    approachPick({ approach: null, tile: fallback }) === fallback;
                const undefinedFallback =
                    approachPick({ tile: fallback }) === fallback;
                const sentinel = {};
                const throwingBank = {
                    tile: fallback,
                    get approach() { throw sentinel; },
                };
                let sameThrownValue = false;
                try {
                    approachPick(throwingBank);
                } catch (error) {
                    sameThrownValue = error === sentinel;
                }
                return {
                    explicitIdentity,
                    nullFallback,
                    undefinedFallback,
                    sameThrownValue,
                };
            })()"#,
        )
        .unwrap();
    assert_eq!(result["explicitIdentity"], true);
    assert_eq!(result["nullFallback"], true);
    assert_eq!(result["undefinedFallback"], true);
    assert_eq!(result["sameThrownValue"], true);
    iso.join();
}

// Frozen `Bank.setNoteMode(on): Promise<void>` on an open bank: one
// set-note-mode verb, then it resolves `undefined` after a tick.
#[test]
fn isolate_bank_set_note_mode_queues_op_when_bank_open() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__rs_ok !== undefined) return;
        globalThis.__rs_ok = false;
        globalThis.__rs_ok = (await Bank.setNoteMode(true)) === undefined;
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_note_on = 602;
    input.bank_note_off = 603;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::SetNoteMode { on: true }
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__rs_ok").unwrap(),
        serde_json::json!(true),
        "setNoteMode resolves void after the accepted host action"
    );
    slot.stop();
}

// Frozen `setNoteMode` never throws: a closed bank is a void no-op with no
// verb, and an open bank presses the live Note/Item pair even when this
// snapshot carries no control ids (the host maps or refuses the press).
#[test]
fn isolate_bank_set_note_mode_never_throws() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__probe !== undefined) return;
        globalThis.__probe = 'pending';
        try {
            const value = await Bank.setNoteMode(true);
            globalThis.__probe = value === undefined ? 'void' : String(value);
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert!(slot.take_actions().is_empty());
    assert_eq!(
        slot.probe("__probe").unwrap(),
        serde_json::json!("void"),
        "a closed bank resolves void"
    );
    slot.stop();

    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_note_on = -1;
    input.bank_note_off = -1;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::SetNoteMode { on: true }
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, false);
    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__probe").unwrap(),
        serde_json::json!("void"),
        "no throw"
    );
    slot.stop();
}

#[test]
fn isolate_live_catalog_uses_selected_certificate_links() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let data = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
    let held = data.item_by_id(1113).expect("rune chainbody is selected");
    assert!(
        !held.is_certificate() && held.certificate_link >= 0,
        "held base 1113 must name its note in selected data"
    );
    let held_id = held.id;
    let held_note = held.certificate_link;
    let note = data.item_by_id(held_note).expect("held note is selected");
    assert!(note.is_certificate());
    assert_eq!(note.certificate_link, held_id);
    let other = data
        .items()
        .iter()
        .find(|item| !item.is_certificate() && item.certificate_link >= 0 && item.id != held_id)
        .expect("another selected cert pair");
    let other_id = other.id;
    let other_note = other.certificate_link;
    let src = format!(
        r#"
import {{ liveCatalog, notedId, unnotedId }} from '../../api/market/catalog.js';
const HELD = {held_id};
const HELD_NOTE = {held_note};
const OTHER = {other_id};
const OTHER_NOTE = {other_note};
export default class T extends LoopingBot {{
    loop() {{
        const cat = liveCatalog();
        globalThis.__probe = JSON.stringify([
            notedId(cat, HELD),
            unnotedId(cat, HELD_NOTE),
            notedId(cat, OTHER),
            unnotedId(cat, OTHER_NOTE),
            cat.notedOf.get(HELD),
            cat.unnotedOf.get(OTHER_NOTE),
            notedId(cat, HELD_NOTE),
            unnotedId(cat, HELD),
            notedId(cat, 999999),
            unnotedId(cat, 999999),
        ]);
    }}
}}
"#
    );
    let iso = LoadIsolate::spawn_with_game_data(src, LoadShape::CompatClass, vec![], data).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let hits: Vec<serde_json::Value> =
        serde_json::from_str(value.as_str().expect("probe string")).expect("json");
    assert_eq!(
        hits,
        serde_json::json!([
            held_note, held_id, other_note, other_id, held_note, other_id,
            // frozen: a note has no note, a base item is its own base, and an
            // unknown id is its own base with no note
            null, held_id, null, 999999
        ])
        .as_array()
        .unwrap()
        .clone(),
        "catalog cert probes"
    );
    iso.join();
}

/// Frozen JiveMarketDumper: Start waits on `liveCatalog().items`, then
/// `logic.ts` `dumpables` folds notes onto their item, drops coins and what
/// the content refuses to trade, and names each line by the client's name and
/// the shop label. The body below is the frozen `dumpables`.
#[test]
fn isolate_live_catalog_answers_the_market_dumper() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let data = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
    let untradeable = data
        .items()
        .iter()
        .find(|item| !item.tradeable && !item.is_certificate() && item.name.is_some())
        .expect("an untradeable selected obj")
        .id;
    let chain_note = data.item_by_id(1113).unwrap().certificate_link;
    let hide_note = data
        .item_by_id(1753)
        .and_then(|hide| (hide.certificate_link >= 0).then_some(hide.certificate_link));
    let src = format!(
        r#"
import {{ clientName, displayName, liveCatalog, notedId, tradeable, unnotedId }} from '../../api/market/catalog.js';
function dumpables(items, cat) {{
    const counts = new Map();
    for (const item of items) {{
        const id = unnotedId(cat, item.id);
        if (id === 995 || !tradeable(id)) continue;
        counts.set(id, (counts.get(id) ?? 0) + Math.max(1, item.count));
    }}
    const out = [];
    for (const [id, count] of counts) {{
        const name = clientName(cat, id);
        if (name === undefined) continue;
        out.push({{ id, name, displayName: displayName(cat, id), notedId: notedId(cat, id), stackable: cat.byId.get(id)?.stackable === true, count }});
    }}
    return out.sort((a, b) => a.displayName.localeCompare(b.displayName));
}}
export default class T extends LoopingBot {{
    loop() {{
        const cat = liveCatalog();
        globalThis.__probe = {{
            items: cat.items.length,
            coinsListed: cat.items.some((r) => r.id === 995),
            noteListed: cat.items.some((r) => r.id === {chain_note}),
            sameRecord: cat.items.find((r) => r.id === 995) === cat.byId.get(995),
            hide: cat.byId.get(1753),
            hideAlias: cat.aliases.get(1753),
            unknownName: clientName(cat, 999999) === undefined,
            unknownLabel: displayName(cat, 999999),
            dump: dumpables([
                {{ id: 995, count: 500 }},
                {{ id: {chain_note}, count: 3 }},
                {{ id: 1113, count: 1 }},
                {{ id: 1753, count: 2 }},
                {{ id: {untradeable}, count: 1 }},
            ], cat),
        }};
    }}
}}
"#
    );
    let iso = LoadIsolate::spawn_with_game_data(src, LoadShape::CompatClass, vec![], data).unwrap();
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert!(probe["items"].as_u64().unwrap() > 1000, "{probe:?}");
    assert_eq!(probe["coinsListed"], true);
    assert_eq!(probe["noteListed"], false, "notes are cert-map rows");
    assert_eq!(probe["sameRecord"], true, "items are byId records");
    assert_eq!(probe["hide"]["name"], "Dragonhide");
    assert_eq!(probe["hide"]["certtemplate"], -1);
    assert_eq!(probe["hideAlias"]["label"], "Green dragonhide");
    assert_eq!(probe["hideAlias"]["words"], serde_json::json!(["green"]));
    assert_eq!(probe["unknownName"], true);
    assert_eq!(probe["unknownLabel"], "item 999999");
    assert_eq!(
        probe["dump"],
        serde_json::json!([
            {
                "id": 1753, "name": "Dragonhide", "displayName": "Green dragonhide",
                "notedId": hide_note, "stackable": false, "count": 2
            },
            {
                "id": 1113, "name": "Rune chainbody", "displayName": "Rune chainbody",
                "notedId": chain_note, "stackable": false, "count": 4
            }
        ])
    );
    iso.join();

    let offline = LoadIsolate::spawn(
        r#"
import { liveCatalog, tradeable, displayName } from '../../api/market/catalog.js';
export default class T extends LoopingBot {
    loop() {
        const hits = [];
        for (const fn of [() => tradeable(995), () => displayName(liveCatalog(), 995)]) {
            try { hits.push(fn()); } catch (e) { hits.push(String(e.message || e)); }
        }
        globalThis.__probe = { items: liveCatalog().items.length, hits };
    }
}
"#
        .into(),
        LoadShape::CompatClass,
        vec![],
    )
    .unwrap();
    offline.on_game_tick(1);
    let probe = offline.probe("__probe").unwrap();
    assert_eq!(probe["items"], 0, "no selected data lists nothing");
    for hit in probe["hits"].as_array().unwrap() {
        assert!(hit.as_str().unwrap_or("").contains("not impl"), "{probe:?}");
    }
    offline.join();
}

// Bounded Reachability fails closed without the native coordinate ranks,
// even when a colocated entity row still carries legacy unbounded bits.
#[test]
fn isolate_reachability_without_coordinate_ranks_fails_closed() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        const withTile = {
            tile() {
                return { x: 3204, z: 3200, level: 0 };
            },
        };
        globalThis.__probe = {
            exact: Reachability.canReach(withTile, {}),
            adj: Reachability.canReach(withTile, { adjacentOk: true }),
            tile: Reachability.canReach({ x: 3204, z: 3200, level: 0 }, {}),
            missing: Reachability.canReach({ x: 9999, z: 9999, level: 0 }, {}),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Steal".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 1,
        id: 9,
        name: Some("Guard"),
        x: 3204,
        z: 3200,
        level: 0,
        distance: 3,
        health: 10,
        max_health: 10,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let walkable = reach_words(&[0, 32]);
    let reachable = reach_words(&[0, 32]);
    let mut snap = base_snapshot();
    snap.npcs = &npcs;
    snap.reach = posted_reach(&walkable, &reachable, &reachable, &[], &[], &[]);
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value["exact"], false,
        "legacy exact bit cannot bypass missing ranks"
    );
    assert_eq!(
        value["adj"], false,
        "entity adjacency cannot bypass missing ranks"
    );
    assert_eq!(
        value["tile"], false,
        "coordinate bit also requires native ranks"
    );
    assert_eq!(
        value["missing"], false,
        "no row on tile is false, not Chebyshev"
    );
    iso.join();
}

// Task 12b — Reachability.canReach must not be Chebyshev ≤ 400.
#[test]
fn isolate_reachability_can_reach_is_not_chebyshev() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        try {
            const far = { x: 3300, z: 3300, level: 0 };
            globalThis.__probe = Reachability.canReach(far, { maxSteps: 400 });
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let cheb = 3300i64 - 3222;
    assert!(
        cheb <= 400,
        "fixture: Chebyshev {cheb} is ≤ 400 so a fake would return true"
    );
    assert_ne!(
        value, true,
        "canReach must not return true from Chebyshev ≤ 400: {value:?}"
    );
    iso.join();
}

fn reach_words(bits: &[usize]) -> Vec<u32> {
    let mut words = vec![0u32; 3];
    for &i in bits {
        words[i / 32] |= 1u32 << (i % 32);
    }
    words
}

fn reach_ranks(entries: &[(usize, u16)]) -> Vec<u16> {
    let mut ranks = vec![u16::MAX; 9 * 8];
    for &(i, rank) in entries {
        ranks[i] = rank;
    }
    ranks
}

fn posted_reach<'a>(
    walkable: &'a [u32],
    reachable: &'a [u32],
    reachable_adj: &'a [u32],
    exact_rank: &'a [u16],
    adjacent_rank: &'a [u16],
    step: &'a [u8],
) -> script::native::snapshot_source::ReachViewInput<'a> {
    script::native::snapshot_source::ReachViewInput {
        available: true,
        base_x: 3200,
        base_z: 3200,
        level: 0,
        width: 9,
        height: 8,
        walkable,
        reachable,
        reachable_adj,
        exact_rank,
        adjacent_rank,
        step,
        canlight: &[],
        stamp: 0,
    }
}

// Coordinate walkable / canReach read the posted native query view.
#[test]
fn isolate_reachability_walkable_and_coordinate_can_reach() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        const t = (x, z, level) => ({ x, z, level });
        globalThis.__probe = {
            open: Reachability.walkable(t(3200, 3200, 0)),
            blocked: Reachability.walkable(t(3203, 3207, 0)),
            offScene: Reachability.walkable(t(3199, 3200, 0)),
            otherPlane: Reachability.walkable(t(3200, 3200, 1)),
            missingLevel: Reachability.walkable({ x: 3200, z: 3200 }),
            nonInt: Reachability.walkable({ x: 3200.5, z: 3200, level: 0 }),
            emptyFloorDefault: Reachability.canReach(t(3204, 3200, 0), {}),
            emptyFloorCapped: Reachability.canReach(t(3204, 3200, 0), { maxSteps: 1 }),
            exactAtFive: Reachability.canReach(t(3204, 3200, 0), { maxSteps: 5 }),
            adjacentAtFive: Reachability.canReach(t(3204, 3200, 0), { adjacentOk: true, maxSteps: 5 }),
            originAtZero: Reachability.canReach(t(3200, 3200, 0), { maxSteps: 0 }),
            adjacentAtZero: Reachability.canReach(t(3200, 3201, 0), { adjacentOk: true, maxSteps: 0 }),
            pocket: Reachability.canReach(t(3208, 3200, 0), {}),
            wall: Reachability.canReach(t(3203, 3207, 0), {}),
            adj: Reachability.canReach(t(3203, 3207, 0), { adjacentOk: true }),
            far: Reachability.canReach(t(3300, 3300, 0), {}),
            bit31: Reachability.walkable(t(3203, 3207, 0)),
            bit32: Reachability.walkable(t(3204, 3200, 0)),
            bit53: Reachability.walkable(t(3206, 3205, 0)),
            bit63: Reachability.walkable(t(3207, 3207, 0)),
            bit64: Reachability.walkable(t(3208, 3200, 0)),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let walkable = reach_words(&[0, 32, 53, 63, 64]);
    let reachable = reach_words(&[0, 32]);
    let adj = reach_words(&[0, 1, 31, 32]);
    let exact_rank = reach_ranks(&[(0, 0), (32, 6)]);
    let adjacent_rank = reach_ranks(&[(0, 0), (1, 0), (31, 3), (32, 5)]);
    let mut snap = base_snapshot();
    snap.reach = posted_reach(
        &walkable,
        &reachable,
        &adj,
        &exact_rank,
        &adjacent_rank,
        &[],
    );
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["open"], true);
    assert_eq!(value["blocked"], false);
    assert_eq!(value["offScene"], false);
    assert_eq!(value["otherPlane"], false);
    assert_eq!(value["missingLevel"], true, "missing level defaults to 0");
    assert_eq!(value["nonInt"], false);
    assert_eq!(value["emptyFloorDefault"], true);
    assert_eq!(value["emptyFloorCapped"], false);
    assert_eq!(value["exactAtFive"], false);
    assert_eq!(
        value["adjacentAtFive"], true,
        "adjacent reach uses the earliest valid native neighbor rank"
    );
    assert_eq!(value["originAtZero"], true);
    assert_eq!(value["adjacentAtZero"], true);
    assert_eq!(
        value["pocket"], false,
        "walkable isolated pocket is not reachable"
    );
    assert_eq!(value["wall"], false);
    assert_eq!(value["adj"], true, "adjacentOk uses adj bits only");

    assert_eq!(value["far"], false, "far empty tile is not Chebyshev-true");
    assert_eq!(value["bit31"], false);
    assert_eq!(value["bit32"], true);
    assert_eq!(value["bit53"], true);
    assert_eq!(value["bit63"], true);
    assert_eq!(value["bit64"], true);
    assert_eq!(
        iso.drain_interacts(),
        Vec::<script::interact::InteractReq>::new(),
        "lookups are sync JS reads, no queued command"
    );
    iso.join();
}

#[test]
fn isolate_reachability_unavailable_and_omitted_delta() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            walkable: Reachability.walkable({ x: 3204, z: 3200, level: 0 }),
            canReach: Reachability.canReach({ x: 3204, z: 3200, level: 0 }, {}),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let walkable = reach_words(&[0, 32]);
    let reachable = reach_words(&[0, 32]);
    let rank = reach_ranks(&[(0, 0), (32, 6)]);
    let mut snap = base_snapshot();
    snap.reach = posted_reach(&walkable, &reachable, &reachable, &rank, &rank, &[]);
    let (keyframe, fp) = script_js::wire::encode_snapshot_delta(None, &snap, false);
    iso.post_snapshot(keyframe);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["walkable"], true);
    assert_eq!(value["canReach"], true);

    let (delta, fp2) = script_js::wire::encode_snapshot_delta(Some(&fp), &snap, false);
    let omitted = script_js::wire::decode_snapshot(&delta).expect("delta");
    assert!(!omitted.has_reach(), "unchanged reach omitted");
    iso.post_snapshot(delta);
    iso.on_game_tick(2);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["walkable"], true, "omitted delta keeps last bits");
    assert_eq!(value["canReach"], true);

    snap.reach = script::native::snapshot_source::ReachViewInput::UNAVAILABLE;
    let (cleared, _) = script_js::wire::encode_snapshot_delta(Some(&fp2), &snap, false);
    iso.post_snapshot(cleared);
    iso.on_game_tick(3);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value["walkable"], false,
        "unavailable post clears last bits"
    );
    assert_eq!(value["canReach"], false);
    iso.join();

    let replacement = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    replacement.on_game_tick(1);
    let value = replacement.probe("__probe").unwrap();
    assert_eq!(value["walkable"], false, "replacement starts unavailable");
    assert_eq!(
        value["canReach"], false,
        "replacement cannot inherit a prior isolate's ranks"
    );
    replacement.join();
}

#[test]
fn isolate_reachability_entity_tiles_use_the_same_coordinate_budget() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        const npc = { tile() { return { x: 3204, z: 3200, level: 0 }; } };
        const ground = { tile() { return { x: 3200, z: 3201, level: 0 }; } };
        globalThis.__probe = {
            npcCapped: Reachability.canReach(npc, { maxSteps: 1 }),
            npcLarge: Reachability.canReach(npc, { maxSteps: 20_000 }),
            npcTileCapped: Reachability.canReach({ x: 3204, z: 3200, level: 0 }, { maxSteps: 1 }),
            groundExact: Reachability.canReach(ground, { maxSteps: 20_000 }),
            groundAdjacentZero: Reachability.canReach(ground, { adjacentOk: true, maxSteps: 0 }),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Steal".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 1,
        id: 9,
        name: Some("Guard"),
        x: 3204,
        z: 3200,
        level: 0,
        distance: 3,
        health: 10,
        max_health: 10,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let ground = [script::native::snapshot_source::GroundItemInput::new(
        script::native::snapshot_source::SceneEntityInput {
            index: 2,
            id: 1779,
            name: Some("Flax"),
            x: 3200,
            z: 3201,
            level: 0,
            distance: 1,
            health: 0,
            max_health: 0,
            in_combat: false,
            animating: false,
            animation: -1,
            actions: &actions,
            reachable: true,
            reachable_adj: true,
            combat_level: 0,
            target_kind: 0,
            target_index: -1,
            size: 0,
            nx: 0,
            nz: 0,
            shape: 0,
            angle: 0,
        },
        1,
    )];
    let walkable = reach_words(&[0, 32]);
    let reachable = reach_words(&[0, 32]);
    let adjacent = reach_words(&[0, 1, 32]);
    let exact_rank = reach_ranks(&[(0, 0), (32, 6)]);
    let adjacent_rank = reach_ranks(&[(0, 0), (1, 0), (32, 5)]);
    let mut snap = base_snapshot();
    snap.npcs = &npcs;
    snap.ground = &ground;
    snap.reach = posted_reach(
        &walkable,
        &reachable,
        &adjacent,
        &exact_rank,
        &adjacent_rank,
        &[],
    );
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["npcCapped"], false, "npc row cannot bypass maxSteps");
    assert_eq!(value["npcLarge"], true);
    assert_eq!(value["npcTileCapped"], false);
    assert_eq!(
        value["groundExact"], false,
        "ground row reachable=true cannot override the native exact rank sentinel"
    );
    assert_eq!(value["groundAdjacentZero"], true);
    iso.join();
}

#[test]
fn isolate_reachability_can_step_reads_posted_masks() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        const t = (x, z, level) => ({ x, z, level });
        globalThis.__probe = {
            openEast: Reachability.canStep(t(3200, 3200, 0), t(3201, 3200, 0)),
            openSouth: Reachability.canStep(t(3200, 3200, 0), t(3200, 3201, 0)),
            wallEast: Reachability.canStep(t(3204, 3200, 0), t(3205, 3200, 0)),
            diagonal: Reachability.canStep(t(3201, 3201, 0), t(3200, 3200, 0)),
            corner: Reachability.canStep(t(3205, 3205, 0), t(3204, 3204, 0)),
            zero: Reachability.canStep(t(3200, 3200, 0), t(3200, 3200, 0)),
            far: Reachability.canStep(t(3200, 3200, 0), t(3202, 3200, 0)),
            offFrom: Reachability.canStep(t(3199, 3200, 0), t(3200, 3200, 0)),
            offTo: Reachability.canStep(t(3200, 3200, 0), t(3199, 3200, 0)),
            otherPlane: Reachability.canStep(t(3200, 3200, 0), t(3201, 3200, 1)),
            missingLevel: Reachability.canStep({ x: 3200, z: 3200 }, { x: 3201, z: 3200 }),
            nonInt: Reachability.canStep({ x: 3200.5, z: 3200, level: 0 }, t(3201, 3200, 0)),
            walkableWallDest: Reachability.walkable(t(3205, 3200, 0)),
            bit31: Reachability.canStep(t(3203, 3207, 0), t(3204, 3207, 0)),
            bit32: Reachability.canStep(t(3204, 3200, 0), t(3204, 3201, 0)),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let walkable = reach_words(&[0, 32, 40]);
    let reachable = reach_words(&[0, 32]);
    let mut step = vec![0u8; 9 * 8];
    step[0] = 0x02 | 0x08;
    step[9] = 0x10;
    step[31] = 0x02;
    step[32] = 0x08;
    let mut snap = base_snapshot();
    snap.reach = posted_reach(&walkable, &reachable, &reachable, &[], &[], &step);
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["openEast"], true);
    assert_eq!(value["openSouth"], true);
    assert_eq!(
        value["wallEast"], false,
        "walkable dest does not make a wall step legal"
    );
    assert_eq!(value["diagonal"], true);
    assert_eq!(value["corner"], false, "unset diagonal corner bit");
    assert_eq!(value["zero"], false);
    assert_eq!(value["far"], false);
    assert_eq!(value["offFrom"], false);
    assert_eq!(value["offTo"], false);
    assert_eq!(value["otherPlane"], false);
    assert_eq!(value["missingLevel"], true, "missing level defaults to 0");
    assert_eq!(value["nonInt"], false);
    assert_eq!(
        value["walkableWallDest"], true,
        "walkable bits stay independent of step"
    );
    assert_eq!(value["bit31"], true);
    assert_eq!(value["bit32"], true);
    assert_eq!(
        iso.drain_interacts(),
        Vec::<script::interact::InteractReq>::new(),
        "lookups are sync JS reads, no queued command"
    );
    iso.join();
}

#[test]
fn isolate_reachability_can_step_unavailable_omitted_and_old_buffer() {
    let src = r#"
import { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = Reachability.canStep(
            { x: 3200, z: 3200, level: 0 },
            { x: 3201, z: 3200, level: 0 }
        );
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let walkable = reach_words(&[0, 32]);
    let reachable = reach_words(&[0, 32]);
    let mut step = vec![0u8; 9 * 8];
    step[0] = 0x02;
    let mut snap = base_snapshot();
    snap.reach = posted_reach(&walkable, &reachable, &reachable, &[], &[], &step);
    let (keyframe, fp) = script_js::wire::encode_snapshot_delta(None, &snap, false);
    iso.post_snapshot(keyframe);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__probe").unwrap(), true);

    let (delta, fp2) = script_js::wire::encode_snapshot_delta(Some(&fp), &snap, false);
    let omitted = script_js::wire::decode_snapshot(&delta).expect("delta");
    assert!(!omitted.has_reach(), "unchanged reach omitted");
    iso.post_snapshot(delta);
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        true,
        "omitted delta keeps last step"
    );

    snap.reach = script::native::snapshot_source::ReachViewInput::UNAVAILABLE;
    let (cleared, _) = script_js::wire::encode_snapshot_delta(Some(&fp2), &snap, false);
    iso.post_snapshot(cleared);
    iso.on_game_tick(3);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        false,
        "unavailable post clears step"
    );
    iso.join();

    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.reach = posted_reach(&walkable, &reachable, &reachable, &[], &[], &[]);
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        false,
        "missing step vector fail-closes like an old buffer"
    );
    iso.join();
}

// walkOpening starts its dedicated Rust machine instead of reducing to a JS walk helper.
#[test]
fn isolate_walk_opening_reports_only_its_measured_door_crossing_once() {
    let src = r#"
import { walkOpening } from '../../event/webwalk/walkOpening.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__probe = 'go';
        globalThis.__crossings ??= [];
        try {
            await walkOpening({ x: 3222, z: 3295, level: 0 }, 0, [], m => __crossings.push(m), { doorStepTicks: 0 });
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let msg = value.as_str().unwrap_or("");
    assert!(
        !msg.contains("walkTo") && !msg.contains("Traversal.walkTo"),
        "walkOpening must not call a missing JS walk helper: {value:?}"
    );
    assert_eq!(value, "go", "walkOpening parks on its native machine");
    let drained = iso.drain_interacts();
    let request_id = match &drained[..] {
        [script::interact::InteractReq::Walk {
            x: 3222,
            z: 3295,
            level: 0,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id,
            track_door_crossing: true,
            avoid: _,
            cross: _,
        }] => *request_id,
        other => panic!("walkOpening starts a native walk segment, got {other:?}"),
    };
    assert_ne!(request_id, 0);
    assert_eq!(iso.probe("__crossings.length").unwrap(), 0);
    let mut crossing = script::native::snapshot_source::DoorCrossingInput {
        request_id: request_id + 1,
        tile: script::native::snapshot_source::TileInput {
            x: 3223,
            z: 3224,
            level: 0,
        },
        name: "Door",
        open_sent: 10,
        opened: 12,
        stepped: 13,
        crossed: 15,
    };
    for tick in 16..=19 {
        if tick == 17 {
            crossing.request_id = request_id;
        }
        snap.tick = tick;
        let native = script::native::snapshot_source::NativeFactsInput {
            door_crossing: Some(crossing),
            ..Default::default()
        };
        iso.post_snapshot(script_js::wire::encode_snapshot_with_native(&snap, native));
        iso.on_game_tick(tick);
        let count = iso.probe("__crossings.length").unwrap();
        assert_eq!(count, usize::from(tick >= 17));
    }
    assert_eq!(
        iso.probe("__crossings[0]").unwrap(),
        "  crossed 'Door' at (3223,3224) (Open sent tick 10, open +2, stepped +3, crossed +5)"
    );
    iso.join();
}

#[test]
fn isolate_walk_opening_arrival_with_only_a_planned_door_does_not_log_a_crossing() {
    use script::native::snapshot_source::{
        InspectHopInput, NativeFactsInput, RouteInspectFactsInput, RouteInspectTerminalInput,
        TileInput,
    };
    let src = r#"
import { walkOpening } from '../../event/webwalk/walkOpening.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__logs = [];
        globalThis.__arrived = await walkOpening({x: 12, z: 10, level: 0}, 0,
            ['door'], m => __logs.push(m), { doorStepTicks: 0 });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.into(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(TileInput {
        x: 10,
        z: 10,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__started").unwrap(), true);
    let requests = iso.drain_interacts();
    let [script::interact::InteractReq::Walk { request_id, .. }] = requests.as_slice() else {
        panic!("expected one walk, got {requests:?}");
    };
    let hops = [InspectHopInput {
        kind: "door",
        loc_id: 1530,
        loc_name: "Door",
        action: "Open",
        option: 1,
        from_x: 11,
        from_z: 10,
        from_level: 0,
        to_x: 12,
        to_z: 10,
        to_level: 0,
        ticks: 2,
    }];
    snap.here = Some(TileInput {
        x: 12,
        z: 10,
        level: 0,
    });
    let native = NativeFactsInput {
        route_inspect: RouteInspectFactsInput {
            latest: RouteInspectTerminalInput {
                seq: 1,
                generation: 1,
                request_id: *request_id,
                ok: true,
                terminal: snap.here,
                hops: &hops,
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    for tick in 2..=4 {
        snap.tick = tick;
        iso.post_snapshot(script_js::wire::encode_snapshot_with_native(&snap, native));
        iso.on_game_tick(tick);
        if iso.probe("globalThis.__arrived === true").unwrap() == true {
            break;
        }
    }
    assert_eq!(iso.probe("globalThis.__arrived").unwrap(), true);
    assert_eq!(iso.probe("__logs").unwrap(), serde_json::json!([]));
    iso.join();
}

// Task 12b — TaskBot.loop awaits execute() so ContinueDialog's continue is not dropped.
#[test]
fn isolate_task_bot_loop_awaits_execute() {
    let src = r#"
import { TaskBot } from '../../api/bot/Bot.js';
import { ContinueDialog } from '../../api/tasks/ContinueDialog.js';
export default class T extends TaskBot {
    onStart() {
        this.add(new ContinueDialog());
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.chat_open = true;
    snap.chat_continue = true;
    snap.chat_modal_id = 4882;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::ContinueDialog { component_id: None }],
        "awaited execute() queues ContinueDialog.continue"
    );
    iso.join();
}

// Task 12b — SettingsStore.saved exposes raw values, not the host display bag.
#[test]
fn isolate_settings_store_saved_ignores_unpersisted_host_bag() {
    let src = r#"
import { SettingsStore } from '../../runtime/Settings.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__rs2b0t_host.settingsBag = { food: 'Lobster' };
        globalThis.__probe = SettingsStore.saved('T', 'food') ?? null;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert!(
        value.is_null(),
        "SettingsStore.saved must omit unset values even if the host display bag contains food: {value:?}"
    );
    iso.join();
}

#[test]
fn isolate_inventory_count_by_id_empty_inv_is_zero() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = Inventory.countById(1113);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let snap = base_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, 0, "empty posted inv is zero of any id, not not-impl");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("not impl")),
        "countById on empty inv must not throw: {logs:?}"
    );
    iso.join();
}

#[test]
fn isolate_inventory_count_by_id_sums_posted_ids() {
    let src = r#"
import { Inventory } from '../../api/inventory/Inventory.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            n: Inventory.countById(526),
            rowId: Inventory.first('Bones') && Inventory.first('Bones').id,
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let ops = ["Bury".to_string()];
    let inv = [item_row(526, Some("Bones"), 5, &ops, false, -1, -1)];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value["n"], 5, "countById sums posted ids");
    assert_eq!(value["rowId"], 526, "posted inv row has id");
    iso.join();
}

#[test]
fn isolate_side_tab_interface_posts_id() {
    let src = r#"
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        try {
            globalThis.__probe = reader.sideTabInterface(6);
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let ifaces = [script::native::snapshot_source::SideTabIfaceInput { index: 6, id: 192 }];
    let mut snap = base_snapshot();
    snap.side_tab_ifaces = &ifaces;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, 192, "sideTabInterface returns posted id, not -1");
    iso.join();
}

#[test]
fn isolate_game_messages_ingest_posted_chat() {
    let src = r#"
import { GameMessages, CANT_REACH } from '../../api/chatbox/gameMessages.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = GameMessages.sawSince(0, CANT_REACH);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let lines = [script::native::snapshot_source::ChatLineInput {
        seq: 3,
        text: "I can't reach that!",
        type_: 0,
        username: None,
    }];
    let mut snap = base_snapshot();
    snap.chat_lines = &lines;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, true, "GameMessages reads posted chat_lines");
    iso.join();
}

#[test]
fn isolate_return_to_anchor_uses_walk_resilient_arity() {
    let src = r#"
import { createReturnToAnchorTask } from '../../api/tasks/Anchor.js';
import Tile from '../../geometry/Tile.js';
export default class T extends LoopingBot {
    async loop() {
        const bot = {
            getAnchor() { return new Tile(3222, 3295, 0); },
            leashRadius() { return 8; },
            setStatus() {},
        };
        const task = createReturnToAnchorTask(bot, { arriveRadius: 0 });
        globalThis.__probe = 'go';
        try {
            await task.execute();
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let msg = value.as_str().unwrap_or("");
    assert!(
        !msg.contains("not impl"),
        "walkResilient(tile, opts) must not throw: {value:?}"
    );
    let drained = iso.drain_interacts();
    match &drained[..] {
        [script::interact::InteractReq::Walk {
            x: 3222,
            z: 3295,
            level: 0,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id,
            track_door_crossing: false,
            avoid: _,
            cross: _,
        }] => assert_ne!(
            *request_id, 0,
            "createReturnToAnchorTask queues walkResilient(tile, opts)"
        ),
        other => panic!("createReturnToAnchorTask queues walkResilient(tile, opts), got {other:?}"),
    }
    iso.join();
}

#[test]
fn isolate_walk_to_queues_native_route_not_scene_walk_to() {
    // An exact walk (radius 0); the frozen option defaults are pinned by
    // behaviour in `walk_options.rs`.
    let src = r#"
import { Traversal } from '../../api/walking/Traversal.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__probe = 'go';
        try {
            await Traversal.walkTo({ x: 3222, z: 3223, level: 0 }, { radius: 0 });
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let msg = value.as_str().unwrap_or("");
    assert!(
        !msg.contains("not impl"),
        "Traversal.walkTo maps onto the existing native walk: {value:?}"
    );
    let drained = iso.drain_interacts();
    match &drained[..] {
        [script::interact::InteractReq::Walk {
            x: 3222,
            z: 3223,
            level: 0,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id,
            track_door_crossing: false,
            avoid: _,
            cross: _,
        }] => assert_ne!(
            *request_id, 0,
            "walkTo queues InteractReq::Walk with an isolate request id"
        ),
        other => panic!("Traversal.walkTo queues native Walk, not scene WalkTo: {other:?}"),
    }
    let wired =
        script_js::wire::decode_interact_batch(&script_js::wire::encode_interact_batch(&drained))
            .expect("v1 walk FB roundtrip");
    assert_eq!(wired, drained, "v1 world walk flags survive the FB wire");
    iso.join();
}

#[test]
fn isolate_walk_resilient_forwards_teleport_opt_in() {
    let src = r#"
import { Traversal } from '../../api/walking/Traversal.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__probe = 'go';
        try {
            await Traversal.walkResilient(
                { x: 3222, z: 3295, level: 0 },
                { radius: 0, useTeleportCatalog: true },
            );
        } catch (e) {
            globalThis.__probe = String(e.message || e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.here = Some(script::native::snapshot_source::TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let msg = value.as_str().unwrap_or("");
    assert!(
        !msg.contains("not impl"),
        "walkResilient(useTeleportCatalog) must not throw: {value:?}"
    );
    let drained = iso.drain_interacts();
    match &drained[..] {
        [script::interact::InteractReq::Walk {
            x: 3222,
            z: 3295,
            level: 0,
            allow_teleports: true,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id,
            track_door_crossing: false,
            avoid: _,
            cross: _,
        }] => assert_ne!(
            *request_id, 0,
            "useTeleportCatalog maps onto FindOptions.allow_teleports"
        ),
        other => panic!("useTeleportCatalog maps onto FindOptions.allow_teleports, got {other:?}"),
    }
    let wired =
        script_js::wire::decode_interact_batch(&script_js::wire::encode_interact_batch(&drained))
            .expect("v1 teleport-mapped walk FB roundtrip");
    assert_eq!(
        wired, drained,
        "mapped allow_teleports true stays true through the FB wire"
    );
    iso.join();
}

#[test]
fn isolate_event_signal_pending_ignores_js_writable_snapshot_hold() {
    let src = r#"
import { EventSignal } from '../../api/execution/EventSignal.js';
export default class T extends LoopingBot {
    capture() {
        const snap = globalThis.__rs2b0t_host.snapshot || {};
        snap.hold = false;
        snap.ours = false;
        globalThis.__probe = EventSignal.pending();
    }
    loop() { this.capture(); }
    onPaint() { this.capture(); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    // An unheld tick runs onStart, so the held tick's onPaint may run.
    let mut snap = ready_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    snap.tick = 2;
    snap.hold = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value, true,
        "pending() must not trust JS-writable snapshot.hold"
    );
    iso.join();
}

#[test]
fn isolate_event_signal_pending_ignores_js_writable_host_hold() {
    let src = r#"
import { EventSignal } from '../../api/execution/EventSignal.js';
export default class T extends LoopingBot {
    onPaint() {
        try { globalThis.__rs2b0t_host.hold = false; } catch (e) {}
        try { globalThis.__rs2b0t_host.ours = false; } catch (e) {}
        globalThis.__probe = EventSignal.pending();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    // An unheld tick runs onStart, so the held tick's onPaint may run.
    let mut snap = ready_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    snap.tick = 2;
    snap.hold = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value, true,
        "pending() must not trust a JS write to host.hold"
    );
    iso.join();
}

#[test]
fn isolate_missing_surfaces_throw_and_rust_policy_tables_are_published() {
    let src = r#"
import { foodOf } from '../../api/loadout/loadoutPlan.js';
import { matchesCommonBankLoot, COMMON_BANK_LOOT } from '../../api/bank/Banking.js';
import { safeToSteal } from '../../api/thieving/stealRules.js';
import { shouldEatFood } from '../../api/combat/food.js';
import { Skills } from '../../api/skills/Skills.js';
import { Game } from '../../api/game/Game.js';
import { HOSTILE_NAMES } from '../../api/thieving/targets.js';
export default class T extends LoopingBot {
    async loop() {
        const hits = [];
        const tryHit = async (fn) => {
            try { await fn(); hits.push('ok'); } catch (e) { hits.push(String(e.message || e)); }
        };
        await tryHit(() => foodOf({ carry: ['Shark'] }, 'Shark'));
        await tryHit(() => matchesCommonBankLoot('uncut sapphire'));
        await tryHit(() => Skills.xp('prayer'));
        await tryHit(() => Skills.hpFraction());
        await tryHit(() => Game.castOnItem('High level alchemy', { name: 'Steel platebody' }));
        globalThis.__probe = JSON.stringify({
            hits,
            loot: COMMON_BANK_LOOT,
            hostile: HOSTILE_NAMES,
            stealOk: safeToSteal(1, 0.5, 0),
            foodFallback: foodOf(null, 'Shark'),
            eatOk: shouldEatFood('Shark', { foodCount: 1, hp: 3, maxHp: 10 }),
        });
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = LoadIsolate::spawn_with_game_data(
        src.to_string(),
        LoadShape::CompatClass,
        vec![],
        api::game_data::for_revision(client::io::ClientRevision::R274).unwrap(),
    )
    .unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("probe string")).expect("json");
    let hits = parsed["hits"].as_array().expect("hits");
    assert_eq!(
        hits.len(),
        5,
        "every missing surface must be probed: {parsed:?}"
    );
    for (i, hit) in hits.iter().enumerate() {
        let s = hit.as_str().unwrap_or("");
        if i == 1 {
            assert_eq!(s, "ok", "the Rust common-loot predicate is supported");
            continue;
        }
        assert!(
            s.contains("not impl"),
            "probe {i} must throw not impl, got {s:?}"
        );
    }
    let loot = parsed["loot"].as_array().expect("COMMON_BANK_LOOT");
    assert!(
        loot.iter().any(|value| value == "uncut"),
        "COMMON_BANK_LOOT must mirror the Rust-owned policy table: {loot:?}"
    );
    assert_eq!(
        parsed["hostile"],
        serde_json::json!(["Guard", "Knight of Ardougne", "Paladin", "Hero"]),
        "HOSTILE_NAMES must match the frozen upstream constant"
    );
    assert_eq!(
        parsed["stealOk"],
        serde_json::json!(true),
        "safeToSteal is a host predicate, not a cloned policy table: {parsed:?}"
    );
    assert_eq!(
        parsed["foodFallback"],
        serde_json::json!("Shark"),
        "foodOf without a carry loadout returns the fallback: {parsed:?}"
    );
    assert_eq!(
        parsed["eatOk"],
        serde_json::json!(true),
        "shouldEatFood is a host predicate, not a silent fake: {parsed:?}"
    );
    iso.join();
}

#[test]
fn isolate_recovery_hints_take_anchor_is_empty_so_here_wins() {
    let src = r#"
import { RecoveryHints } from '../../runtime/RecoveryHints.js';
export default class T extends LoopingBot {
    loop() {
        let raw;
        let threw = null;
        try { raw = RecoveryHints.takeAnchor(); } catch (e) { threw = String(e.message || e); }
        const here = { x: 3235, z: 3295, level: 0 };
        const camp = raw ?? here;
        globalThis.__probe = JSON.stringify({ threw, raw, camp });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("probe string")).expect("json");
    assert!(
        parsed["threw"].is_null(),
        "empty hint store must not throw (?? here would never run): {parsed:?}"
    );
    assert!(
        parsed["raw"].is_null(),
        "takeAnchor must not invent a camp tile: {parsed:?}"
    );
    assert_eq!(
        parsed["camp"]["x"], 3235,
        "takeAnchor() ?? here must keep the live tele tile: {parsed:?}"
    );
    assert_eq!(parsed["camp"]["z"], 3295);
    iso.join();
}

#[test]
fn set_combat_style_strength_queues_posted_aggressive_if_button() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = Game.setCombatStyle('strength'); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let styles = [script::native::snapshot_source::CombatStyleInput {
        mode: 1,
        label: "(Aggressive)",
        component_id: 77,
    }];
    snap.combat_styles = &styles;
    let tabs = [script::native::snapshot_source::SideTabIfaceInput { index: 0, id: 900 }];
    snap.side_tab_ifaces = &tabs;
    let widgets = [
        script::native::snapshot_source::WidgetFactInput {
            component_id: 77,
            root_component_id: 900,
            parent_id: 901,
            type_: 5,
            button_type: 5,
            client_code: 0,
            x: 10,
            y: 300,
            width: 20,
            height: 20,
            hidden: false,
            text: None,
            alternate_text: None,
            button_text: None,
            target_base: None,
            model_type: 0,
            model_id: -1,
            script_opcode: 5,
            script_varp: 43,
            script_value: 1,
            colour: 0,
            inventory_ready: false,
            items: &[],
        },
        script::native::snapshot_source::WidgetFactInput {
            component_id: 78,
            root_component_id: 900,
            parent_id: 901,
            type_: 4,
            button_type: 0,
            client_code: 0,
            x: 40,
            y: 300,
            width: 80,
            height: 20,
            hidden: false,
            text: Some("(Aggressive)"),
            alternate_text: None,
            button_text: None,
            target_base: None,
            model_type: 0,
            model_id: -1,
            script_opcode: 0,
            script_varp: 0,
            script_value: 0,
            colour: 0,
            inventory_ready: false,
            items: &[],
        },
    ];
    let facts = client_adapter_facts(None, -1, -1, &widgets);
    post_snapshot_with_client_adapter(&iso, &snap, facts);
    iso.on_game_tick(1);
    let _ = iso.probe("__probe");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::IfButton { component_id: 77 }]
    );
    iso.join();
}

/// The posted widget facts walk only the shown side tab. With the inventory
/// shown, the combat tab's styles still come from the rows Rust posts from the
/// combat tab's own tree (JiveKQ found no styles on the wave-2 head and left
/// the Kalphite lair three times without attacking).
#[test]
fn combat_styles_and_set_combat_mode_read_the_combat_tab_while_another_tab_is_shown() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__styles = Game.combatStyles();
        globalThis.__set = Game.setCombatMode(1);
        globalThis.__missing = Game.setCombatMode(3);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let styles = [
        script::native::snapshot_source::CombatStyleInput {
            mode: 0,
            label: "(Accurate)",
            component_id: 76,
        },
        script::native::snapshot_source::CombatStyleInput {
            mode: 1,
            label: "(Aggressive)",
            component_id: 77,
        },
    ];
    snap.combat_styles = &styles;
    let tabs = [
        script::native::snapshot_source::SideTabIfaceInput { index: 0, id: 900 },
        script::native::snapshot_source::SideTabIfaceInput { index: 3, id: 3213 },
    ];
    snap.side_tab_ifaces = &tabs;
    // The inventory tab is shown: no posted widget sits under the combat root.
    let facts = client_adapter_facts(None, -1, -1, &[]);
    post_snapshot_with_client_adapter(&iso, &snap, facts);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__styles").unwrap(),
        serde_json::json!([
            { "mode": 0, "label": "(Accurate)" },
            { "mode": 1, "label": "(Aggressive)" }
        ])
    );
    assert_eq!(iso.probe("__set").unwrap(), serde_json::json!(true));
    assert_eq!(iso.probe("__missing").unwrap(), serde_json::json!(false));
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::IfButton { component_id: 77 }]
    );
    iso.join();
}

#[test]
fn has_combat_style_strength_requires_current_mode_not_just_a_posted_row() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = Game.hasCombatStyle('strength'); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let styles = [script::native::snapshot_source::CombatStyleInput {
        mode: 1,
        label: "Aggressive",
        component_id: 77,
    }];
    snap.combat_styles = &styles;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(
        probe,
        serde_json::json!(false),
        "Accurate (mode 0, unposted varp) must not count as hasCombatStyle('strength'): {probe:?}"
    );

    let varps = [script::native::snapshot_source::VarpInput {
        index: 43,
        value: 1,
    }];
    snap.varps = &varps;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(
        probe,
        serde_json::json!(true),
        "posted com_mode 1 plus Aggressive row is the selected strength style: {probe:?}"
    );
    iso.join();
}

#[test]
fn set_combat_style_empty_rows_throws_not_impl() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() {
        try {
            Game.setCombatStyle('strength');
            globalThis.__probe = 'ok';
        } catch (e) {
            globalThis.__probe = String(e);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.combat_styles = &[];
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    let msg = probe.as_str().unwrap_or("");
    assert!(
        msg.contains("not impl: Game.setCombatStyle: combat_styles empty"),
        "empty combat_styles must throw not impl with why, got {probe:?}"
    );
    assert!(
        iso.drain_interacts().is_empty(),
        "must not queue a button when rows are empty"
    );
    iso.join();
}

#[test]
fn npc_snap_total_health_aliases_max_health() {
    let src = r#"
import { Npcs } from '../../api/npcs/Npcs.js';
export default class T extends LoopingBot {
    loop() {
        const n = Npcs.all()[0];
        globalThis.__probe = n && n.snap && n.snap.totalHealth;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Attack".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 1,
        id: 42,
        name: Some("Chicken"),
        x: 3235,
        z: 3295,
        level: 0,
        distance: 1,
        health: 3,
        max_health: 7,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let mut snap = base_snapshot();
    snap.npcs = &npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe, 7, "snap.totalHealth must alias posted max_health");
    iso.join();
}

#[test]
fn game_scene_state_ready_and_energy_read_posted_fields() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            state: Game.sceneState(),
            ready: Game.sceneReady(),
            energy: Game.energy(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.ingame = true;
    snap.scene_state = 2;
    snap.run_energy = 50;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe["state"], 2, "sceneState forwards posted scene_state");
    assert_eq!(
        probe["ready"], true,
        "sceneReady is ingame && scene_state==2"
    );
    assert_eq!(probe["energy"], 50, "energy forwards posted run_energy");
    iso.join();
}

#[test]
fn npc_targets_me_follows_posted_face_entity() {
    let src = r#"
import { Npcs } from '../../api/npcs/Npcs.js';
export default class T extends LoopingBot {
    loop() {
        const n = Npcs.all()[0];
        globalThis.__probe = {
            level: n.level,
            me: n.targetsMe(),
            other: n.targetsAnotherPlayer(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Attack".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 1,
        id: 9,
        name: Some("Guard"),
        x: 3220,
        z: 3220,
        level: 0,
        distance: 3,
        health: 10,
        max_health: 10,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 5,
        target_kind: 2,
        target_index: 0,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let mut snap = base_snapshot();
    snap.self_slot = 0;
    snap.npcs = &npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe["level"], 5);
    assert_eq!(probe["me"], true);
    assert_eq!(probe["other"], false);
    iso.join();
}

#[test]
fn npc_targets_another_player_when_face_entity_not_self() {
    let src = r#"
import { Npcs } from '../../api/npcs/Npcs.js';
export default class T extends LoopingBot {
    loop() {
        const n = Npcs.all()[0];
        globalThis.__probe = {
            me: n.targetsMe(),
            other: n.targetsAnotherPlayer(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Attack".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 1,
        id: 9,
        name: Some("Guard"),
        x: 3220,
        z: 3220,
        level: 0,
        distance: 3,
        health: 10,
        max_health: 10,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 5,
        target_kind: 2,
        target_index: 7,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let mut snap = base_snapshot();
    snap.self_slot = 0;
    snap.npcs = &npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe["me"], false);
    assert_eq!(probe["other"], true);
    iso.join();
}

#[test]
fn game_weight_and_camera_read_posted_fields() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            w: Game.weight(),
            yaw: Game.cameraYaw(),
            pitch: Game.cameraPitch(),
            mode: Game.combatStyleMode(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.weight = 24;
    snap.camera_yaw = 512;
    snap.camera_pitch = 200;
    snap.varps = &[script::native::snapshot_source::VarpInput {
        index: 43,
        value: 1,
    }];
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let v = iso.probe("__probe").unwrap();
    assert_eq!(v["w"], 24);
    assert_eq!(v["yaw"], 512);
    assert_eq!(v["pitch"], 200);
    assert_eq!(v["mode"], 1, "combatStyleMode is varp 43");
    iso.join();
}

#[test]
fn set_camera_yaw_queues_host_write() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = Game.setCameraYaw(100);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__probe").unwrap(), true);
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::SetCameraYaw { yaw: 100 }],
        "setCameraYaw queues set-camera-yaw for the host write"
    );
    iso.join();
}

#[test]
fn game_cast_on_loc_queues_use_widget_on() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
import { Locs } from '../../api/locs/Locs.js';
export default class T extends LoopingBot {
    async loop() {
        const loc = Locs.query().nearest();
        globalThis.__probe = await Game.castOnLoc('High level alchemy', loc);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Use".to_string()];
    let locs = [script::native::snapshot_source::SceneEntityInput {
        index: 0,
        id: 873,
        name: Some("Tree"),
        x: 3220,
        z: 3220,
        level: 0,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let spells = [script::native::snapshot_source::CombatStyleInput {
        mode: 0,
        label: "High level alchemy",
        component_id: 1234,
    }];
    let mut snap = base_snapshot();
    snap.locs = &locs;
    snap.spell_buttons = &spells;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__probe");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::UseWidgetOn {
            component_id: 1234,
            kind: "loc".into(),
            target_name: Some("Tree".into()),
            x: 3220,
            z: 3220,
            level: 0,
            index: None,
            target_id: None,
            target_item_id: None,
            target_item_slot: None,
        }],
        "Game.castOnLoc queues use-widget-on from posted spell label and loc tile"
    );
    iso.join();
}

#[test]
fn bank_count_by_id_sums_posted_ids() {
    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = Bank.countById(526);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let ops = ["Withdraw 1".to_string()];
    let bank = [item_row(526, Some("Bones"), 12, &ops, false, -1, -1)];
    let mut snap = base_snapshot();
    snap.bank = &bank;
    snap.bank_open = true;
    snap.bank_loaded = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe, 12, "Bank.countById sums posted bank row ids");
    iso.join();
}

#[test]
fn bank_snapshot_methods_read_posted_native_rows_and_preserve_shape() {
    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__bankRead = {
            isOpen: Bank.isOpen(),
            loaded: Bank.loaded(),
            ready: Bank.ready(),
            snapshotReady: Bank.snapshotReady(),
            snapshotGeneration: Bank.snapshotGeneration(),
            items: Bank.items(),
            count: Bank.count('STRAẞE'),
            countById: Bank.countById(526),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let ops = ["Withdraw 1".to_string(), "Deposit-All".to_string()];
    let first = script::native::snapshot_source::ItemRowInput {
        slot: 4,
        ..item_row(526, Some("Straße"), 3, &ops, true, 105, 701)
    };
    let second = script::native::snapshot_source::ItemRowInput {
        slot: 5,
        ..item_row(526, Some("Straße"), 2, &ops, false, 106, 702)
    };
    let bank = [first, second];
    let mut snap = base_snapshot();
    snap.bank = &bank;
    snap.bank_open = true;
    snap.bank_loaded = false;
    iso.post_snapshot(script_js::wire::encode_snapshot_with_native(
        &snap,
        script::native::snapshot_source::NativeFactsInput {
            bank_snapshot_generation: Some(17),
            ..Default::default()
        },
    ));
    iso.on_game_tick(1);
    let result: serde_json::Value = iso.probe("__bankRead").unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "isOpen": true,
            "loaded": true,
            "ready": true,
            "snapshotReady": false,
            "snapshotGeneration": 17,
            "items": [
                {
                    "name": "Straße",
                    "count": 3,
                    "id": 526,
                    "slot": 4,
                    "comId": 701,
                    "ops": ["Withdraw 1", "Deposit-All"],
                    "noted": true,
                    "cert": 105
                },
                {
                    "name": "Straße",
                    "count": 2,
                    "id": 526,
                    "slot": 5,
                    "comId": 702,
                    "ops": ["Withdraw 1", "Deposit-All"],
                    "noted": false,
                    "cert": 106
                }
            ],
            "count": 5,
            "countById": 5
        })
    );
    iso.join();
}

#[test]
fn bank_count_by_id_keeps_missing_id_failure_and_empty_result() {
    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        try {
            globalThis.__countById = Bank.countById(526);
        } catch (error) {
            globalThis.__countById = { message: error.message, kind: error.kind };
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let bank = [item_row(0, Some("Bones"), 12, &[], false, -1, -1)];
    let mut snap = base_snapshot();
    snap.bank = &bank;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__countById").unwrap(),
        serde_json::json!({
            "message": "not impl: Bank.countById",
            "kind": "not-implemented",
        })
    );

    snap.tick = 2;
    snap.bank = &[];
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    assert_eq!(iso.probe("__countById").unwrap(), 0);
    iso.join();
}

#[test]
fn banking_native_predicates_preserve_callbacks_and_settings() {
    let src = r#"
import {
    depositMatcher,
    depositAllExcept,
    PERIODIC_BANK_SETTINGS,
    RANDOM_EVENT_CASKET_ID,
} from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__bankingNative) return;
        let nameCoercions = 0;
        const shortInput = {
            toString() {
                nameCoercions += 1;
                return 'Uncut ruby';
            },
        };
        const marker = { marker: true };
        let sawOriginal = false;
        const shortMatcher = depositMatcher((name) => {
            sawOriginal = name === shortInput;
            return marker;
        }, true);
        const shortResult = shortMatcher(shortInput, RANDOM_EVENT_CASKET_ID);

        const commonInput = {
            toString() {
                nameCoercions += 1;
                return 'Mystery box';
            },
        };
        let commonSawOriginal = false;
        const commonMatcher = depositMatcher((name) => {
            commonSawOriginal ||= name === commonInput;
            return 0;
        }, true);
        const commonById = commonMatcher(commonInput, RANDOM_EVENT_CASKET_ID);
        const missingId = commonMatcher('Mystery box');
        const explicitUndefinedId = commonMatcher('Mystery box', undefined);
        const noCommonMatcher = depositMatcher(() => false, false);
        const noCommon = noCommonMatcher({
            toString() {
                nameCoercions += 1;
                return 'Mystery box';
            },
        }, RANDOM_EVENT_CASKET_ID);

        const thrown = { thrown: true };
        let sameThrownValue = false;
        try {
            depositMatcher(() => { throw thrown; }, true)('Uncut sapphire');
        } catch (error) {
            sameThrownValue = error === thrown;
        }

        const except = depositAllExcept(['Straße']);
        globalThis.__bankingNative = {
            settings: PERIODIC_BANK_SETTINGS,
            shortValuePreserved: shortResult === marker,
            sawOriginal,
            commonById,
            commonSawOriginal,
            missingId,
            explicitUndefinedId,
            noCommon,
            sameThrownValue,
            nameCoercions,
            keptCaseInsensitive: except('STRAẞE'),
            otherName: except('Bones'),
            emptyName: except(''),
        };
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let data = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
    let iso =
        LoadIsolate::spawn_with_game_data(src.to_string(), LoadShape::CompatClass, vec![], data)
            .unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let result: serde_json::Value = iso.probe("__bankingNative").unwrap();
    assert_eq!(result["shortValuePreserved"], true);
    assert_eq!(result["sawOriginal"], true);
    assert_eq!(result["commonById"], true);
    assert_eq!(result["commonSawOriginal"], true);
    assert_eq!(result["missingId"], false);
    assert_eq!(result["explicitUndefinedId"], false);
    assert_eq!(result["noCommon"], false);
    assert_eq!(result["sameThrownValue"], true);
    assert_eq!(result["nameCoercions"], 1);
    assert_eq!(result["keptCaseInsensitive"], false);
    assert_eq!(result["otherName"], true);
    assert_eq!(result["emptyName"], false);
    assert_eq!(
        result["settings"],
        serde_json::json!({
            "bankStrategy": {
                "type": "string",
                "default": "Off",
                "options": ["Off", "Loot count", "Time", "Either"],
                "label": "Periodic bank",
                "help": "save accumulated loot so a death does not lose it all"
            },
            "bankEveryItems": {
                "type": "number",
                "default": 15,
                "min": 1,
                "max": 27,
                "label": "Bank at N loot items"
            },
            "bankEveryMinutes": {
                "type": "number",
                "default": 10,
                "min": 1,
                "max": 120,
                "label": "Bank every N minutes"
            },
            "bankCommonJunk": {
                "type": "boolean",
                "default": true,
                "label": "Also bank gems/fruit/beer/kebabs/caskets"
            }
        })
    );
    iso.join();
}

#[test]
fn bank_wait_ready_resolves_when_posted_open_and_loaded() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        try {
            globalThis.__probe = await Bank.waitReady(1000);
        } catch (e) {
            globalThis.__probe = String(e);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    let probe = slot.probe("__probe").unwrap();
    assert_eq!(
        probe, true,
        "open, loaded native bank returns ready immediately, got {probe:?}"
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn bank_ready_loaded_and_snapshot_ready_are_distinct() {
    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            loaded: Bank.loaded(),
            snapshotReady: Bank.snapshotReady(),
            ready: Bank.ready(),
            isOpen: Bank.isOpen(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.bank_open = true;
    snap.bank_loaded = true;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let empty = iso.probe("__probe").unwrap();
    assert_eq!(empty["loaded"], false, "empty items are not Bank.loaded");
    assert_eq!(
        empty["snapshotReady"], true,
        "posted bank_loaded is snapshotReady"
    );
    assert_eq!(empty["ready"], true, "empty complete banks are ready");
    assert_eq!(empty["isOpen"], true);

    let ops = ["Withdraw 1".to_string()];
    let bank = [item_row(526, Some("Bones"), 12, &ops, false, -1, -1)];
    snap.bank = &bank;
    snap.bank_loaded = false;
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    let items = iso.probe("__probe").unwrap();
    assert_eq!(items["loaded"], true, "posted rows are Bank.loaded");
    assert_eq!(items["snapshotReady"], false);
    assert_eq!(
        items["ready"], true,
        "non-empty items keep ready when snapshotReady is false"
    );

    snap.bank_open = false;
    snap.bank = &[];
    snap.tick = 3;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(3);
    let closed = iso.probe("__probe").unwrap();
    assert_eq!(closed["loaded"], false);
    assert_eq!(closed["snapshotReady"], false);
    assert_eq!(closed["ready"], false);
    iso.join();
}

#[test]
fn bank_wait_ready_returns_immediately_when_closed_or_already_ready() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__closed === undefined) {
            globalThis.__closed = await Bank.waitReady(1000);
            return;
        }
        if (globalThis.__ready === undefined) {
            globalThis.__ready = await Bank.waitReady(1000);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(slot.probe("__closed").unwrap(), serde_json::json!(false));

    input.bank_open = true;
    input.bank_loaded = true;
    tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__ready").unwrap(), serde_json::json!(true));
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn bank_wait_ready_resolves_false_when_the_bank_closes_before_ready() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__probe = await Bank.waitReady(5000);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("typeof globalThis.__probe").unwrap(),
        serde_json::json!("undefined"),
        "waitReady stays parked until open-and-ready or close"
    );

    input.bank_open = false;
    tick_bank_slot(&mut slot, &mut input, 2, -1, -1, &mut snapshot);
    assert_eq!(slot.probe("__probe").unwrap(), serde_json::json!(false));
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn bank_wait_snapshot_after_rejects_negative_generation() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Bank } from '../../api/bank/Bank.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__probe = await Bank.waitSnapshotAfter(-1, 1000);
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__probe").unwrap(), serde_json::json!(false));
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn traversal_pure_walk_and_with_teles_are_nav_flag_objects() {
    let src = r#"
import { Traversal } from '../../api/walking/Traversal.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            pure: Traversal.pureWalk && Traversal.pureWalk.useTeleportCatalog,
            teles: Traversal.withTeles && Traversal.withTeles.useTeleportCatalog,
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe["pure"], false, "pureWalk is NAV_PURE_WALK flags");
    assert_eq!(probe["teles"], true, "withTeles is NAV_WITH_TELES flags");
    iso.join();
}

#[test]
fn direct_navigator_walk_without_a_player_tile_is_false_and_sends_nothing() {
    let src = r#"
import { DirectNavigator } from '@rs2b0t/api';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = DirectNavigator.walk({ x: 3222, z: 3218, level: 0 });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__probe").unwrap(),
        false,
        "frozen DirectNavigator.walk returns false without reader.worldTile()"
    );
    assert!(
        iso.drain_interacts().is_empty(),
        "no scene click without a player tile"
    );
    iso.join();
}

// Task 4 — Trade.* reads posted TradeView; request queues Npc Trade.
#[test]
fn isolate_trade_empty_is_inactive_with_no_partner() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            active: Trade.active(),
            partner: Trade.partner(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(
        probe.get("active"),
        Some(&false.into()),
        "empty trade is inactive"
    );
    assert!(
        probe.get("partner").map(|v| v.is_null()).unwrap_or(false),
        "empty trade has no partner"
    );
    iso.join();
}

#[test]
fn isolate_trade_posted_offer_reads_partner_and_screen() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            onOffer: Trade.onOfferScreen(),
            partner: Trade.partner(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.trade_offer_open = true;
    snap.trade_partner = Some("bob");
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe.get("onOffer"), Some(&true.into()));
    assert_eq!(probe.get("partner").and_then(|v| v.as_str()), Some("bob"));
    iso.join();
}

#[test]
fn isolate_trade_request_queues_player_trade() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Trade.request('bob');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = [
        "Attack".to_string(),
        "Follow".to_string(),
        "Report".to_string(),
        "Trade with".to_string(),
    ];
    let players = [script::native::snapshot_source::SceneEntityInput {
        index: 3,
        id: 3,
        name: Some("bob"),
        x: 3222,
        z: 3222,
        level: 0,
        distance: 1,
        health: 99,
        max_health: 99,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 1,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 3222,
        nz: 3222,
        shape: 0,
        angle: 0,
    }];
    let mut snap = ready_snapshot();
    snap.players = &players;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    let reqs = iso.drain_interacts();
    assert_eq!(
        reqs,
        vec![script::interact::InteractReq::Player {
            name: "bob".into(),
            action: "Trade with".into(),
        }],
        "Trade.request queues the posted op-4 Trade with label"
    );
    iso.join();
}

#[test]
fn isolate_trade_accept_queues_posted_if_button() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Trade.accept();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.trade_offer_open = true;
    snap.trade_accept_id = 9001;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::IfButton { component_id: 9001 }],
        "Trade.accept queues if-button on posted trade_accept_id"
    );
    iso.join();
}

#[test]
fn isolate_trade_decline_queues_posted_if_button() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Trade.decline();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.trade_offer_open = true;
    snap.trade_decline_id = 9002;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::IfButton { component_id: 9002 }],
        "Trade.decline queues if-button on posted trade_decline_id"
    );
    iso.join();
}

#[test]
fn isolate_trade_offer_queues_offer_x_on_selected_side_row() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Trade.offer('Bones', 2);
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let mut first = item_row(526, Some("Bones"), 5, &[], false, 0, 3322);
    first.slot = 0;
    let mut second = item_row(526, Some("Bones"), 3, &[], false, 0, 3322);
    second.slot = 1;
    let side = [first, second];
    snap.trade_offer_open = true;
    snap.trade_side = &side;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::InvButton {
            id: 526,
            slot: 0,
            component: 3322,
            operation: 5,
            bank_generation: 0,
        }],
        "Trade.offer n presses Offer X on the selected id+slot"
    );
    iso.join();
}

#[test]
fn isolate_trade_offer_all_queues_inv_button_on_selected_side_row() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Trade.offerAll('Bones');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let mut first = item_row(526, Some("Bones"), 5, &[], false, 0, 3322);
    first.slot = 0;
    let mut second = item_row(526, Some("Bones"), 3, &[], false, 0, 3322);
    second.slot = 1;
    let side = [first, second];
    snap.trade_offer_open = true;
    snap.trade_side = &side;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::InvButton {
            id: 526,
            slot: 0,
            component: 3322,
            operation: 4,
            bank_generation: 0,
        }],
        "Trade.offerAll presses Offer All on the first matching id+slot"
    );
    iso.join();
}

#[test]
fn isolate_trade_remove_all_queues_inv_button_on_first_mine_row() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        await Trade.removeAll();
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let mut first = item_row(379, Some("Lobster"), 1, &[], false, 0, 3415);
    first.slot = 0;
    let mut second = item_row(379, Some("Lobster"), 1, &[], false, 0, 3415);
    second.slot = 1;
    let mine = [first, second];
    snap.trade_offer_open = true;
    snap.trade_mine = &mine;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::InvButton {
            id: 379,
            slot: 0,
            component: 3415,
            operation: 4,
            bank_generation: 0,
        }],
        "Trade.removeAll presses Remove All on the first mine row"
    );
    iso.join();
}

#[test]
fn isolate_trade_my_offer_and_their_offer_read_name_and_count() {
    let src = r#"
import { Trade } from '../../api/trade/Trade.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = JSON.stringify({
            mine: Trade.myOffer(),
            theirs: Trade.theirOffer(),
        });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let mine = [item_row(379, Some("Lobster"), 2, &[], false, 0, 9201)];
    let theirs = [item_row(995, Some("Coins"), 100, &[], false, 0, -1)];
    snap.trade_mine = &mine;
    snap.trade_theirs = &theirs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("probe string")).expect("json");
    assert_eq!(
        parsed["mine"],
        serde_json::json!([{ "id": 379, "name": "Lobster", "count": 2 }]),
        "Trade.myOffer() maps posted trade_mine rows to {{id,name,count}}"
    );
    assert_eq!(
        parsed["theirs"],
        serde_json::json!([{ "id": 995, "name": "Coins", "count": 100 }]),
        "Trade.theirOffer() maps posted trade_theirs rows to {{id,name,count}}"
    );
    iso.join();
}

// Task 6/38 — Shop.* reads posted shop_open / shop_stock; buy queues the
// exact shop row for the Rust-owned batch.
#[test]
fn isolate_shop_closed_is_not_open_with_empty_stock() {
    let src = r#"
import { Shop } from '../../api/shop/Shop.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            open: Shop.isOpen(),
            stock: Shop.stock(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(
        probe.get("open"),
        Some(&false.into()),
        "closed shop is not open"
    );
    assert_eq!(
        probe.get("stock"),
        Some(&serde_json::json!([])),
        "closed shop stock is empty"
    );
    iso.join();
}

#[test]
fn isolate_shop_open_reads_posted_stock_row() {
    let src = r#"
import { Shop } from '../../api/shop/Shop.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            open: Shop.isOpen(),
            stock: Shop.stock(),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.shop_open = true;
    let stock = [item_row(377, Some("Lobster"), 100, &[], false, -1, 9201)];
    snap.shop_stock = &stock;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe.get("open"), Some(&true.into()));
    assert_eq!(
        probe.get("stock"),
        Some(&serde_json::json!([{ "name": "Lobster", "count": 100, "slot": -1 }])),
        "open shop maps posted shop_stock rows with their observed slot"
    );
    iso.join();
}

#[test]
fn isolate_shop_buy_queues_the_exact_posted_shop_row() {
    let src = r#"
import { Shop } from '../../api/shop/Shop.js';
export default class T extends LoopingBot {
    loop() { Shop.buy('Lobster', 1); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.shop_open = true;
    let stock = [item_row(377, Some("Lobster"), 100, &[], false, -1, 9201)];
    snap.shop_stock = &stock;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::ShopButton {
            kind: "buy".into(),
            name: "Lobster".into(),
            id: 377,
            slot: -1,
            component: 9201,
            chunk: 1,
        }],
        "Shop.buy('Lobster', 1) queues one Buy 1 on the exact posted row"
    );
    iso.join();
}

#[test]
fn isolate_shop_buy_batches_the_frozen_ten_five_one() {
    let src = r#"
import { Shop } from '../../api/shop/Shop.js';
export default class T extends LoopingBot {
    loop() { Shop.buy('Lobster', 7); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.shop_open = true;
    let stock = [item_row(377, Some("Lobster"), 100, &[], false, -1, 9201)];
    snap.shop_stock = &stock;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("1 + 1");
    assert_eq!(
        iso.drain_interacts(),
        vec![
            script::interact::InteractReq::ShopButton {
                kind: "buy".into(),
                name: "Lobster".into(),
                id: 377,
                slot: -1,
                component: 9201,
                chunk: 5,
            },
            script::interact::InteractReq::ShopButton {
                kind: "buy".into(),
                name: "Lobster".into(),
                id: 377,
                slot: -1,
                component: 9201,
                chunk: 1,
            },
            script::interact::InteractReq::ShopButton {
                kind: "buy".into(),
                name: "Lobster".into(),
                id: 377,
                slot: -1,
                component: 9201,
                chunk: 1,
            },
        ],
        "Shop.buy('Lobster', 7) queues 5+1+1 in one tick, never a count dialog"
    );
    iso.join();
}

#[test]
fn snapshot_wake_settles_shop_purchase_without_advancing_tick() {
    let iso = spawn_ready(
        r#"
import { Shop } from '../../api/shop/Shop.js';
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        if (globalThis.__loops !== 1) return;
        globalThis.__bought = await Shop.buy('Lobster', 1);
        globalThis.__finishedAt = Game.tick();
    }
}
"#
        .into(),
        LoadShape::CompatClass,
        vec![],
    );
    let mut snap = base_snapshot();
    snap.shop_open = true;
    let stock = [item_row(377, Some("Lobster"), 100, &[], false, -1, 9201)];
    snap.shop_stock = &stock;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    iso.probe("true").unwrap();
    assert!(matches!(
        iso.drain_interacts().as_slice(),
        [script::interact::InteractReq::ShopButton {
            kind,
            chunk: 1,
            ..
        }] if kind == "buy"
    ));
    assert_eq!(
        iso.probe("globalThis.__bought ?? null").unwrap(),
        serde_json::Value::Null
    );
    let loops = iso.probe("globalThis.__loops").unwrap();

    let inventory = [item_row(377, Some("Lobster"), 1, &[], false, -1, 0)];
    let stock_after = [item_row(377, Some("Lobster"), 99, &[], false, -1, 9201)];
    snap.inv = &inventory;
    snap.inv_size = 1;
    snap.shop_stock = &stock_after;
    post_snapshot_input(&iso, &snap);
    iso.on_snapshot_change_at(1, 1, 1);

    assert_eq!(iso.probe("globalThis.__bought").unwrap(), 1);
    assert_eq!(iso.probe("globalThis.__finishedAt").unwrap(), 1);
    assert_eq!(iso.probe("globalThis.__rs2b0t_host.tick").unwrap(), 1);
    assert_eq!(iso.probe("globalThis.__loops").unwrap(), loops);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn snapshot_progress_does_not_refresh_shop_event_budget() {
    let iso = spawn_ready(
        r#"
import { Shop } from '../../api/shop/Shop.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__loops = (globalThis.__loops || 0) + 1;
        if (globalThis.__loops !== 1) return;
        globalThis.__bought = await Shop.buy('Lobster', 25);
    }
}
"#
        .into(),
        LoadShape::CompatClass,
        vec![],
    );
    let mut snap = base_snapshot();
    snap.shop_open = true;
    let stock = [item_row(377, Some("Lobster"), 100, &[], false, -1, 9201)];
    snap.shop_stock = &stock;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    iso.probe("true").unwrap();
    assert_eq!(
        iso.drain_interacts()
            .into_iter()
            .map(|op| match op {
                script::interact::InteractReq::ShopButton { chunk, .. } => chunk,
                other => panic!("unexpected interaction: {other:?}"),
            })
            .collect::<Vec<_>>(),
        vec![10, 10, 5]
    );

    let inventory = [item_row(377, Some("Lobster"), 10, &[], false, -1, 0)];
    let stock_after = [item_row(377, Some("Lobster"), 90, &[], false, -1, 9201)];
    snap.inv = &inventory;
    snap.inv_size = 1;
    snap.shop_stock = &stock_after;
    post_snapshot_input(&iso, &snap);
    iso.on_snapshot_change_at(1, 1, 1);
    assert_eq!(
        iso.probe("globalThis.__bought ?? null").unwrap(),
        serde_json::Value::Null
    );
    assert_eq!(iso.probe("globalThis.__loops").unwrap(), 1);
    assert!(
        iso.drain_interacts().is_empty(),
        "the changed snapshot cannot dispatch another batch in tick 1"
    );

    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(2);
    iso.probe("true").unwrap();
    assert_eq!(
        iso.drain_interacts()
            .into_iter()
            .map(|op| match op {
                script::interact::InteractReq::ShopButton { chunk, .. } => chunk,
                other => panic!("unexpected interaction: {other:?}"),
            })
            .collect::<Vec<_>>(),
        vec![10, 5]
    );
    iso.join();
}

#[test]
fn isolate_shop_buy_by_id_throws_not_impl() {
    let src = r#"
import { Shop } from '../../api/shop/Shop.js';
export default class T extends LoopingBot {
    loop() { Shop.buyById(377, 1); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("not impl") && l.contains("Shop.buyById")),
        "Shop.buyById stays not impl, logs: {logs:?}"
    );
    iso.join();
}

#[test]
fn isolate_light_fire_queues_tinderbox_use_on_logs() {
    let src = r#"
import { lightFire } from '../../api/firemaking/LightFire.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__probe = null;
        globalThis.__probe = await lightFire('Logs');
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let inv = [nc(Some("Tinderbox"), 1), nc(Some("Logs"), 5)];
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("true");
    assert_eq!(
        iso.probe("__probe").unwrap(),
        serde_json::Value::Null,
        "a queued use-on is not a completed light"
    );
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::UseOn {
            name: "Tinderbox".into(),
            kind: "inv".into(),
            target_name: Some("Logs".into()),
            x: 0,
            z: 0,
            level: 0,
            index: None,
            source_item_id: None,
            source_item_slot: None,
            target_item_id: None,
            target_item_slot: None,
        }],
        "lightFire is tinderbox use-on logs, not a burn-lane planner"
    );
    iso.join();
}

#[test]
fn isolate_firemaking_spots_and_log_keys_and_find_burn_lane_not_impl() {
    let src = r#"
import { FIRE_SPOTS, LOG_LEVELS, findBurnLane } from '../../api/firemaking/Firemaking.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            spots: Object.keys(FIRE_SPOTS),
            logs: Object.keys(LOG_LEVELS),
        };
        try { findBurnLane(); } catch (e) { globalThis.__err = String(e && e.message ? e.message : e); }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    let spots = probe
        .get("spots")
        .and_then(|v| v.as_array())
        .expect("FIRE_SPOTS keys");
    for name in ["Varrock East", "Varrock West", "Draynor", "Seers"] {
        assert!(
            spots.iter().any(|v| v.as_str() == Some(name)),
            "FIRE_SPOTS must include {name}, got {spots:?}"
        );
    }
    let logs = probe
        .get("logs")
        .and_then(|v| v.as_array())
        .expect("LOG_LEVELS keys");
    for name in [
        "Logs",
        "Oak logs",
        "Willow logs",
        "Maple logs",
        "Yew logs",
        "Magic logs",
    ] {
        assert!(
            logs.iter().any(|v| v.as_str() == Some(name)),
            "LOG_LEVELS must include {name}, got {logs:?}"
        );
    }
    let err = iso.probe("__err").unwrap();
    let msg = err.as_str().unwrap_or("");
    assert!(
        msg.contains("not impl") && msg.contains("findBurnLane"),
        "findBurnLane stays not impl, got {msg:?}"
    );
    iso.join();
}

#[test]
fn isolate_bot_host_tick_count_reads_posted_tick() {
    let src = r#"
import { BotHost } from '../../runtime/BotHost.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = BotHost.tickCount; }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    snap.tick = 42;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value.as_i64(),
        Some(42),
        "BotHost.tickCount is the posted snapshot tick, not a packet listener"
    );
    iso.join();
}

#[test]
fn isolate_input_interact_npc_queues_posted_op() {
    let src = r#"
import { Input } from '../../input/Input.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = Input.interactNpc(7, 1); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let talk = ["Talk-to".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 7,
        id: 1,
        name: Some("Hans"),
        x: 3222,
        z: 3218,
        level: 0,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &talk,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    }];
    let mut snap = base_snapshot();
    snap.npcs = &npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value, true,
        "interactNpc queues when the posted npc has that op"
    );
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::Npc {
            name: "Hans".into(),
            action: "Talk-to".into(),
            index: Some(7),
        }],
        "Input.interactNpc hits Interactions, not MiniMenuAction"
    );
    iso.join();
}

#[test]
fn isolate_model_npc_is_the_existing_class() {
    let src = r#"
import { Npc as ModelNpc } from '../../api/model/Npc.js';
import { Npcs } from '../../api/npcs/Npcs.js';
export default class T extends LoopingBot {
    loop() {
        const a = Npcs.nearest(1)[0];
        globalThis.__probe = a instanceof ModelNpc;
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let talk = ["Talk-to".to_string()];
    let npcs = [script::native::snapshot_source::SceneEntityInput {
        index: 1,
        id: 1,
        name: Some("Hans"),
        x: 3222,
        z: 3218,
        level: 0,
        distance: 1,
        health: 0,
        max_health: 0,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &talk,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 3222,
        nz: 3218,
        shape: 0,
        angle: 0,
    }];
    let mut snap = ready_snapshot();
    snap.npcs = &npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value, true,
        "api/model/Npc is the same class npcs.js already exports"
    );
    iso.join();
}

#[test]
fn isolate_pack_rules_matches_any_and_count_matching() {
    let src = r#"
import { matchesAny, countMatching, shouldEat } from '../../api/inventory/packRules.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = {
            hit: matchesAny('Big bones', ['bones', 'hide']),
            miss: matchesAny('Coins', ['bones']),
            count: countMatching([{ name: 'Bones', count: 3 }, { name: 'Big bones', count: 2 }], ['bones']),
            eat: shouldEat(10, 10, 5, 1),
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe.get("hit"), Some(&true.into()));
    assert_eq!(probe.get("miss"), Some(&false.into()));
    assert_eq!(probe.get("count"), Some(&5.into()));
    assert_eq!(
        probe.get("eat"),
        Some(&false.into()),
        "shouldEat is a predicate (no eat at full hp when heal would waste)"
    );
    iso.join();
}

#[test]
fn pack_rules_predicates() {
    let src = r#"
import { shouldPanic, shouldBank, shouldRestock, shouldEat } from '../../api/inventory/packRules.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = JSON.stringify({
            panicLowNoFood: shouldPanic(0.2, 0.25, 0),
            panicLowWithFood: shouldPanic(0.2, 0.25, 1),
            panicAtGate: shouldPanic(0.25, 0.25, 0),
            bankAt: shouldBank(8, 8, false),
            bankEmptyFull: shouldBank(0, 8, true),
            restock: shouldRestock(2, 5),
            eatFloor: shouldEat(3, 10, 20, 1),
            eatNoFood: shouldEat(3, 10, 20, 0),
        });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("probe string")).expect("json");
    assert_eq!(
        parsed["panicLowNoFood"],
        serde_json::json!(true),
        "shouldPanic(0.2, 0.25, 0): {parsed:?}"
    );
    assert_eq!(
        parsed["panicLowWithFood"],
        serde_json::json!(false),
        "shouldPanic(0.2, 0.25, 1): {parsed:?}"
    );
    assert_eq!(
        parsed["panicAtGate"],
        serde_json::json!(false),
        "shouldPanic(0.25, 0.25, 0): {parsed:?}"
    );
    assert_eq!(
        parsed["bankAt"],
        serde_json::json!(true),
        "shouldBank(8, 8, false): {parsed:?}"
    );
    assert_eq!(
        parsed["bankEmptyFull"],
        serde_json::json!(false),
        "shouldBank(0, 8, true): {parsed:?}"
    );
    assert_eq!(
        parsed["restock"],
        serde_json::json!(true),
        "shouldRestock(2, 5): {parsed:?}"
    );
    assert_eq!(
        parsed["eatFloor"],
        serde_json::json!(true),
        "shouldEat at safety floor: {parsed:?}"
    );
    assert_eq!(
        parsed["eatNoFood"],
        serde_json::json!(false),
        "shouldEat with no food: {parsed:?}"
    );
    iso.join();
}

#[test]
fn eat_predicates() {
    let src = r#"
import { shouldEat } from '../../api/inventory/packRules.js';
import { shouldEatFood, shouldEatToUseFood, foodForms } from '../../api/combat/food.js';
export default class T extends LoopingBot {
    loop() {
        let formsErr = null;
        try { globalThis.__forms = foodForms('Shark'); } catch (e) { formsErr = String(e && e.message ? e.message : e); }
        const opts = { hp: 3, maxHp: 10, heal: 20, foodCount: 1 };
        globalThis.__probe = JSON.stringify({
            shouldEat: shouldEat(3, 10, 20, 1),
            shouldEatFood: shouldEatFood('Shark', { hp: 3, maxHp: 10, foodCount: 1 }),
            shouldEatToUseFood: shouldEatToUseFood(opts),
            typeofShouldEat: typeof shouldEat(3, 10, 20, 1),
            typeofShouldEatFood: typeof shouldEatFood('Shark', { hp: 3, maxHp: 10, foodCount: 1 }),
            formsErr,
            forms: globalThis.__forms || null,
        });
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = LoadIsolate::spawn_with_game_data(
        src.to_string(),
        LoadShape::CompatClass,
        vec![],
        api::game_data::for_revision(client::io::ClientRevision::R274).unwrap(),
    )
    .unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("probe string")).expect("json");
    assert_eq!(
        parsed["typeofShouldEat"],
        serde_json::json!("boolean"),
        "shouldEat returns boolean: {parsed:?}"
    );
    assert_eq!(
        parsed["typeofShouldEatFood"],
        serde_json::json!("boolean"),
        "shouldEatFood returns boolean: {parsed:?}"
    );
    // hp=3 at safety floor with Shark heal 20 → eat
    assert_eq!(
        parsed["shouldEat"],
        serde_json::json!(true),
        "shouldEat(3,10,20,1) at floor: {parsed:?}"
    );
    assert_eq!(
        parsed["shouldEatFood"],
        serde_json::json!(true),
        "shouldEatFood Shark at floor: {parsed:?}"
    );
    assert_eq!(
        parsed["shouldEatToUseFood"],
        serde_json::json!(true),
        "shouldEatToUseFood at floor: {parsed:?}"
    );
    assert_eq!(
        parsed["forms"],
        serde_json::json!(["shark"]),
        "foodForms identity: {parsed:?}"
    );
    assert_eq!(
        parsed["formsErr"],
        serde_json::Value::Null,
        "foodForms does not throw: {parsed:?}"
    );
    iso.join();
}

/// The clue paint line must draw: the idle line while no clue machine is
/// live, and never a throw that blanks a card's whole paint panel.
#[test]
fn isolate_clue_paint_draws_the_idle_line_without_a_clue() {
    let src = r#"
import { Paint } from '../../paint/Paint.js';
import { paintClueProgress } from '../../api/ai/clues/cluePaint.js';
export default class T extends LoopingBot {
    loop() {
        const frame = Paint.begin(globalThis.__rs2b0t_paint_ctx, { dock: 'chatbox' });
        paintClueProgress(frame, 'watching the pack for clues');
        frame.end();
        globalThis.__probe = 'painted';
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe, "painted", "onPaint must complete with a clue paint");
    let logs = iso.drain_logs();
    assert!(
        logs.iter().all(|l| !l.contains("not impl")),
        "no clue in progress is the frozen idle line, never a not-impl: {logs:?}"
    );
    iso.join();
}

/// `bot.settings` and the drop/shop tables are cached per posted object, so a
/// new bag or content post must invalidate the cache, not answer the old one.
#[test]
fn isolate_settings_and_content_caches_invalidate_on_a_new_post() {
    let src = r#"
import { DROP_DB } from '../../data/dropdb.js';
import { SHOP_DB } from '../../data/shopdb.js';
export default class T extends LoopingBot {
    loop() {
        const host = globalThis.__rs2b0t_host;
        const read = (fn) => {
            try {
                return String(fn());
            } catch (e) {
                return 'throw:' + String(e.message || e);
            }
        };
        const first = { str: this.settings.str('mode', 'none'), drop: read(() => DROP_DB['Goblin']) };
        host.settingsBag = { mode: 'second' };
        host.content = { selected_facts: false, drop_db: { Goblin: ['Coins'] } };
        const second = { str: this.settings.str('mode', 'none'), drop: read(() => DROP_DB['Goblin']) };
        const shops = read(() => Object.keys(SHOP_DB).length);
        globalThis.__probe = JSON.stringify({ first, second, shops });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(value.as_str().unwrap()).unwrap();
    assert_eq!(
        parsed["first"]["str"], "none",
        "no posted bag reads the fallback: {parsed:?}"
    );
    assert!(
        parsed["first"]["drop"]
            .as_str()
            .unwrap_or("")
            .contains("throw"),
        "no posted drop table throws: {parsed:?}"
    );
    assert_eq!(parsed["second"]["str"], "second", "{parsed:?}");
    assert_eq!(parsed["second"]["drop"], "Coins", "{parsed:?}");
    assert_eq!(parsed["shops"], "0", "{parsed:?}");
    iso.join();
}

#[test]
fn isolate_hash_bot_shop_import_resolves_at_start() {
    let src = r#"
import { Shop } from '#/bot/api/shop/Shop.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = typeof Shop.open; }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("#/bot/ Shop must resolve at Start, not only in the unloadable scan");
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(
        value.as_str(),
        Some("function"),
        "hash Shop import loads the existing Shop module"
    );
    iso.join();
}

#[test]
fn isolate_input_held_op_matches_posted_id_not_array_index() {
    let src = r#"
import { Input } from '../../input/Input.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = Input.heldOp(1511, 0, 0, 1); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let bury = ["Bury".to_string()];
    let use_op = ["Use".to_string()];
    let inv = [
        item_row(526, Some("Bones"), 1, &bury, false, -1, -1),
        item_row(1511, Some("Logs"), 1, &use_op, false, -1, -1),
    ];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let value = iso.probe("__probe").unwrap();
    assert_eq!(value, true, "heldOp finds the posted id in a sparse inv");
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::Held {
            name: "Logs".into(),
            action: "Use".into(),
            slot: None,
            target_item_id: None,
        }],
        "heldOp must not treat slot as a packed-array index"
    );
    iso.join();
}

#[test]
fn isolate_special_energy_throws_without_posted_varp() {
    let src = r#"
import { Special } from '../../api/combat/Special.js';
export default class T extends LoopingBot {
    loop() { Special.energy(); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("not impl") && l.contains("Special")),
        "Special.energy must not invent 0 when sa_energy was never posted: {logs:?}"
    );
    iso.join();
}

#[test]
fn isolate_special_energy_reads_posted_varp() {
    let src = r#"
import { Special } from '../../api/combat/Special.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = Special.energy(); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let varps = [script::native::snapshot_source::VarpInput {
        index: 300,
        value: 500,
    }];
    let mut snap = base_snapshot();
    snap.varps = &varps;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__probe").unwrap(), 500);
    iso.join();
}

#[test]
fn isolate_quest_points_read_posted_qp_varp() {
    let src = r#"
import { Quests } from '../../api/ui/questlog/Quests.js';
export default class T extends LoopingBot {
    loop() { globalThis.__probe = Quests.points(); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let varps = [
        script::native::snapshot_source::VarpInput {
            index: 100,
            value: 7,
        },
        script::native::snapshot_source::VarpInput {
            index: 101,
            value: 12,
        },
    ];
    let mut snap = base_snapshot();
    snap.varps = &varps;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    assert_eq!(iso.probe("__probe").unwrap(), 12);
    iso.join();
}

#[test]
fn isolate_input_held_op_throws_without_posted_ids() {
    let src = r#"
import { Input } from '../../input/Input.js';
export default class T extends LoopingBot {
    loop() { Input.heldOp(1511, 0, 0, 1); }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let ops = ["Use".to_string()];
    let inv = [item_row(0, Some("Logs"), 1, &ops, false, -1, -1)];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("__rs_bot");
    let logs = iso.drain_logs();
    assert!(
        logs.iter()
            .any(|l| l.contains("not impl") && l.contains("Input.heldOp")),
        "heldOp must not invent a slot when inv ids were never posted: {logs:?}"
    );
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn isolate_host_content_posts_rust_coordinate_tables() {
    let src = r#"
import {
    AL_KHARID_BANK,
    COW_LOCATIONS,
    nearestCowLocation,
} from '../../data/cowKillerLocations.js';
import { RUNES } from '../../data/runeCraftLocations.js';
export default class T extends LoopingBot {
    loop() {
        const c = globalThis.__rs2b0t_host.content || {};
        globalThis.__probe = {
            cows: COW_LOCATIONS.map((row) => row.name),
            nearestCow: nearestCowLocation({ x: 3013, z: 3355, level: 0 })?.name,
            nearestCowLum: nearestCowLocation({ x: 3253, z: 3282, level: 0 })?.name,
            cowToll: COW_LOCATIONS[0]?.usesAlKharidToll,
            alBank: { x: AL_KHARID_BANK.x, z: AL_KHARID_BANK.z },
            air: { bank: RUNES['Air rune']?.bank, x: RUNES['Air rune']?.ruins.x, z: RUNES['Air rune']?.ruins.z },
            fires: (c.fire_plots || []).map((p) => p.name),
            rocks: c.rock_type_names || [],
            hasItems: Object.prototype.hasOwnProperty.call(c, 'items'),
            hasRuneRoutes: Object.prototype.hasOwnProperty.call(c, 'rune_routes'),
            ve_x: ((c.fire_plots || []).find((p) => p.name === 'Varrock East') || {}).bank?.x,
        };
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }
    let game_data = api::game_data::for_revision(client::io::ClientRevision::R289)
        .expect("selected R289 game data");
    let expected_rocks = api::gather_methods::rock_type_names(game_data.as_ref());
    let iso = LoadIsolate::spawn_with_game_data(
        src.to_string(),
        LoadShape::CompatClass,
        vec![],
        game_data.clone(),
    )
    .unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    let cow_names: Vec<&str> = script::content::COW_FIELDS.iter().map(|f| f.name).collect();
    let fire_names: Vec<&str> = script::content::FIRE_PLOTS.iter().map(|p| p.name).collect();
    assert_eq!(
        probe
            .get("cows")
            .and_then(|v| v.as_array())
            .map(|a| { a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>() }),
        Some(cow_names),
        "COW_LOCATIONS must be materialized from the Rust table: {probe:?}"
    );
    assert_eq!(
        probe.get("hasItems").and_then(|value| value.as_bool()),
        Some(false)
    );
    assert_eq!(probe["hasRuneRoutes"], false);
    assert_eq!(probe["nearestCow"], "South of Falador");
    assert_eq!(probe["nearestCowLum"], "Lumbridge cow field");
    assert_eq!(probe["cowToll"], true);
    assert_eq!(probe["alBank"], serde_json::json!({"x": 3269, "z": 3167}));
    assert_eq!(
        probe["air"],
        serde_json::json!({"bank": "Falador East", "x": 2983, "z": 3288})
    );
    assert_eq!(
        probe
            .get("fires")
            .and_then(|v| v.as_array())
            .map(|a| { a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>() }),
        Some(fire_names),
        "handle.content.fire_plots must be the Rust table: {probe:?}"
    );
    assert_eq!(
        probe
            .get("rocks")
            .and_then(|v| v.as_array())
            .map(|a| { a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>() }),
        Some(expected_rocks),
        "handle.content.rock_type_names must follow the selected mining rows: {probe:?}"
    );
    let ve = script::content::FIRE_PLOTS
        .iter()
        .find(|p| p.name == "Varrock East")
        .expect("Varrock East");
    assert_eq!(probe.get("ve_x"), Some(&serde_json::json!(ve.bank.x)));
    iso.join();
}

#[test]
fn isolate_fire_spots_bank_tiles_match_host_content() {
    let src = r#"
import { FIRE_SPOTS } from '../../api/firemaking/Firemaking.js';
export default class T extends LoopingBot {
    loop() {
        const c = globalThis.__rs2b0t_host.content;
        const rust = (c.fire_plots || []).find((p) => p.name === 'Varrock East');
        const js = FIRE_SPOTS['Varrock East'];
        globalThis.__probe = {
            rust: rust && rust.bank && rust.bank.x,
            js: js && js.bank && js.bank.x,
        };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    let rust = probe.get("rust").and_then(|v| v.as_i64());
    let js = probe.get("js").and_then(|v| v.as_i64());
    assert!(
        rust.is_some(),
        "Rust fire plot must be on the handle: {probe:?}"
    );
    assert_eq!(
        js, rust,
        "FIRE_SPOTS must read handle content, not a JS duplicate: {probe:?}"
    );
    iso.join();
}

#[test]
fn isolate_quests_all_is_empty_without_posted_journal() {
    // rs2b0t's `reader.questStatuses()` is `[]` while the quest tab is not loaded
    // (`ClientAdapter.ts:1615-1620`), so `Quests.all()` is `[]` and `Quests.status()` is 'unknown'.
    let src = r#"
import { Quests } from '../../api/ui/questlog/Quests.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = { all: Quests.all(), status: Quests.status('Lost City') };
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__probe").unwrap();
    assert_eq!(probe, serde_json::json!({ "all": [], "status": "unknown" }));
    let logs = iso.drain_logs();
    assert!(
        !logs.iter().any(|l| l.contains("not impl")),
        "an implemented member must not report not impl: {logs:?}"
    );
    iso.join();
}

#[test]
fn session_reset_discards_unread_old_interactions_and_preserves_the_isolate() {
    let iso = spawn_ready(
        script_js::native_fixture(
            r#"export function tick(api) {
            globalThis.__rs_n = (globalThis.__rs_n || 0) + 1;
            globalThis.__rs2b0t_host.interact.push({op:"set-camera-yaw", yaw:globalThis.__rs_n});
        }"#,
        ),
        LoadShape::NativeTick,
        vec![],
    );
    iso.on_game_tick(1);
    // Probe is ordered behind the real tick but does not pump its reply queue:
    // the interaction batch is still unread when the session changes.
    assert_eq!(
        iso.probe("globalThis.__rs_n").unwrap(),
        serde_json::json!(1)
    );
    iso.reset_session_work(None);
    assert!(iso.drain_interacts().is_empty());
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("globalThis.__rs_n").unwrap(),
        serde_json::json!(2)
    );
    assert_eq!(
        iso.drain_interacts(),
        vec![script::interact::InteractReq::SetCameraYaw { yaw: 2 }]
    );
    iso.join();
}

#[test]
fn isolate_area_loads_from_api_and_internal_module_paths() {
    let src = r#"
import { Area as PublicArea, Tile } from '@rs2b0t/api';
import { Area as InternalArea } from '../../api/AreaImportProbe.js';

export default class T extends LoopingBot {
    loop() {
        const rectangle = PublicArea.rectangular(
            new Tile(10, 20, 1),
            new Tile(12, 18, 9),
        );
        const circle = InternalArea.circular(new Tile(40, 50, 2), 5);
        const rectangleRandom = rectangle.getRandomTile();
        const circleRandom = circle.getRandomTile();
        const center = new Tile(40, 50, 2);
        const liveCircle = PublicArea.circular(center, 0);
        center.x = 41;
        center.z = 51;
        center.level = 3;
        const liveCircleRandom = liveCircle.getRandomTile();

        class CustomArea extends PublicArea {
            contains(tile) { return tile.x === 7; }
            getRandomTile() { return new Tile(8, 9, 1); }
        }
        const custom = new CustomArea();
        const customRandom = custom.getRandomTile();

        let handlelessError = null;
        try {
            new PublicArea().contains({ x: 10, z: 18, level: 1 });
        } catch (error) {
            handlelessError = error;
        }

        globalThis.__area_probe = {
            sameClass: PublicArea === InternalArea,
            rectangleIsArea: rectangle instanceof PublicArea,
            circleIsArea: circle instanceof PublicArea,
            rectangleMinEdge: rectangle.contains({ x: 10, z: 18, level: 1 }),
            rectangleMaxEdge: rectangle.contains({ x: 12, z: 20, level: 1 }),
            rectangleOutside: rectangle.contains({ x: 13, z: 20, level: 1 }),
            rectangleUsesAPlane: !rectangle.contains({ x: 10, z: 18, level: 9 }),
            rectangleMissingLevel: !rectangle.contains({ x: 10, z: 18 }),
            rectangleNonNumberLevel: !rectangle.contains({ x: 10, z: 18, level: '1' }),
            rectangleRandomIsTile: rectangleRandom instanceof Tile,
            rectangleRandomInside: rectangle.contains(rectangleRandom),
            circleBoundary: circle.contains({ x: 43, z: 54, level: 2 }),
            circleOutside: !circle.contains({ x: 43, z: 55, level: 2 }),
            circleOtherPlane: !circle.contains({ x: 40, z: 50, level: 1 }),
            circleMissingLevel: !circle.contains({ x: 40, z: 50 }),
            circleNonNumberLevel: !circle.contains({ x: 40, z: 50, level: '2' }),
            circleRandomIsTile: circleRandom instanceof Tile,
            circleRandomInside: circle.contains(circleRandom),
            liveCircleMovesOnMutation:
                liveCircle.contains({ x: 41, z: 51, level: 3 }) &&
                !liveCircle.contains({ x: 40, z: 50, level: 2 }),
            liveCircleRandomUsesMutation: liveCircleRandom.equals(center),
            customIsArea: custom instanceof PublicArea,
            customContainsOverride: custom.contains({ x: 7 }),
            customRandomOverride:
                customRandom instanceof Tile && customRandom.equals(new Tile(8, 9, 1)),
            handlelessError:
                handlelessError instanceof Error &&
                handlelessError.message === 'invalid area: expected an Area value',
        };
    }
}
"#;
    let siblings = vec![(
        "/rs2b0t/bot/api/AreaImportProbe.js".to_string(),
        "export { Area } from '../geometry/Area.js';".to_string(),
    )];
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, siblings).unwrap();
    post_snapshot_input(&iso, &base_snapshot());
    iso.on_game_tick(1);
    let probe = iso.probe("__area_probe").expect("Area probe");
    assert_eq!(
        probe,
        serde_json::json!({
            "sameClass": true,
            "rectangleIsArea": true,
            "circleIsArea": true,
            "rectangleMinEdge": true,
            "rectangleMaxEdge": true,
            "rectangleOutside": false,
            "rectangleUsesAPlane": true,
            "rectangleMissingLevel": true,
            "rectangleNonNumberLevel": true,
            "rectangleRandomIsTile": true,
            "rectangleRandomInside": true,
            "circleBoundary": true,
            "circleOutside": true,
            "circleOtherPlane": true,
            "circleMissingLevel": true,
            "circleNonNumberLevel": true,
            "circleRandomIsTile": true,
            "circleRandomInside": true,
            "liveCircleMovesOnMutation": true,
            "liveCircleRandomUsesMutation": true,
            "customIsArea": true,
            "customContainsOverride": true,
            "customRandomOverride": true,
            "handlelessError": true,
        })
    );
    iso.join();
}

fn case23_chicken<'a>(
    actions: &'a [String],
    index: i32,
) -> script::native::snapshot_source::SceneEntityInput<'a> {
    script::native::snapshot_source::SceneEntityInput {
        index,
        id: 41,
        name: Some("Chicken"),
        x: 3222,
        z: 3222,
        level: 0,
        distance: 0,
        health: 10,
        max_health: 10,
        in_combat: false,
        animating: false,
        animation: -1,
        actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 1,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 3222,
        nz: 3222,
        shape: 0,
        angle: 0,
    }
}

/// §28.7 case 1: execute the actual Fight machine through its V8 wrapper.
/// The returned false values from `armSpecial` and `Sustain.run` are ignored;
/// the pending sustain is polled without reinvoking it, and one disappearance
/// of the engaged NPC produces one `countKill` notification.
#[test]
fn seat_case_1_hunt_sustain_and_count_kill_run_through_v8_once() {
    let src = r#"
import { Fight } from '../../api/combat/hunting/combat.js';
import { Sustain } from '../../api/sustain/Sustain.js';
const site = {
    key: 'case-1-v8',
    target: 'Chicken',
    boxes: [{ minX: 3210, maxX: 3230, minZ: 3210, maxZ: 3230, level: 0 }],
    meleeAnchor: { x: 3222, z: 3222, level: 0 },
};
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__case1Started) return;
        globalThis.__case1Started = true;
        globalThis.__armCalls = 0;
        globalThis.__sustainCalls = 0;
        globalThis.__killCalls = 0;
        globalThis.__fightDone = false;
        globalThis.__fightError = null;
        Sustain.set(() => {
            globalThis.__sustainCalls++;
            return new Promise((resolve) => {
                globalThis.__releaseSustain = resolve;
            });
        });
        const host = {
            hpFraction() { return 1; },
            hasFood() { return true; },
            needEat() { return false; },
            armSpecial() {
                globalThis.__armCalls++;
                return Promise.resolve(false);
            },
            countKill() {
                globalThis.__killCalls++;
                return { ignored: true };
            },
        };
        new Fight(host, site).execute().then(
            () => { globalThis.__fightDone = true; },
            (error) => { globalThis.__fightError = String(error && error.message || error); },
        );
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Attack".to_string()];
    let chickens = [case23_chicken(&actions, 7)];
    let no_npcs: [script::native::snapshot_source::SceneEntityInput<'_>; 0] = [];
    let mut interactions = Vec::new();

    for tick in 1..=12 {
        let mut snap = ready_snapshot();
        snap.tick = tick;
        snap.npcs = &chickens;
        post_snapshot_input(&iso, &snap);
        iso.on_game_tick(tick);
        let _ = iso.probe("true");
        interactions.extend(iso.drain_interacts());
    }

    assert_eq!(
        iso.probe("__sustainCalls").unwrap(),
        1,
        "Fight must call the installed Sustain hook through runMachine"
    );
    assert_eq!(iso.probe("__killCalls").unwrap(), 0);
    assert!(
        interactions.iter().any(|request| matches!(
            request,
            script::interact::InteractReq::Npc {
                name,
                action,
                index: Some(7),
            } if name == "Chicken" && action == "Attack"
        )),
        "armSpecial's awaited Promise(false) must not prevent the product attack: {interactions:?}"
    );
    assert!(
        iso.probe("__armCalls")
            .unwrap()
            .as_i64()
            .is_some_and(|count| count > 0),
        "the fight must call armSpecial before continuing"
    );
    assert_eq!(iso.probe("__fightDone").unwrap(), false);

    iso.probe("__releaseSustain(false)").unwrap();
    for tick in 13..=20 {
        let mut snap = ready_snapshot();
        snap.tick = tick;
        snap.npcs = &no_npcs;
        post_snapshot_input(&iso, &snap);
        iso.on_game_tick(tick);
        let _ = iso.probe("true");
        interactions.extend(iso.drain_interacts());
        if iso.probe("__fightDone").unwrap().as_bool() == Some(true) {
            break;
        }
    }
    assert_eq!(iso.probe("__fightError").unwrap(), serde_json::Value::Null);
    assert_eq!(
        iso.probe("__sustainCalls").unwrap(),
        1,
        "settling the pending callback must not invoke Sustain a second time"
    );
    assert_eq!(iso.probe("__killCalls").unwrap(), 1);
    assert_eq!(iso.probe("__fightDone").unwrap(), true);

    let mut snap = ready_snapshot();
    snap.tick = 21;
    snap.npcs = &no_npcs;
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(21);
    let _ = iso.probe("true");
    assert_eq!(
        iso.probe("__killCalls").unwrap(),
        1,
        "the later absent-NPC snapshot must not replay the terminal countKill"
    );
    iso.join();
}

/// §28.7 case 23, `ask/ignored`: unlike a synchronous return, a Promise from
/// Hunt's notification callback is the retained `not impl` host discrepancy.
/// The frozen caller ignores the value, but this characterization must not
/// silently reinterpret the Promise as an awaited callback.
#[test]
fn seat_case_23_hunt_count_kill_promise_fails_the_real_ask_path() {
    let src = r#"
import { Fight } from '../../api/combat/hunting/combat.js';
const site = {
    key: 'case-23-kill-promise',
    target: 'Chicken',
    boxes: [{ minX: 3210, maxX: 3230, minZ: 3210, maxZ: 3230, level: 0 }],
    meleeAnchor: { x: 3222, z: 3222, level: 0 },
};
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__killStarted) return;
        globalThis.__killStarted = true;
        globalThis.__killCalls = 0;
        globalThis.__killError = null;
        new Fight({
            hpFraction() { return 1; },
            hasFood() { return true; },
            needEat() { return false; },
            countKill() {
                globalThis.__killCalls++;
                return Promise.resolve(1);
            },
        }, site).execute().catch(error => {
            globalThis.__killError = String(error && error.message || error);
        });
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Attack".to_string()];
    let chickens = [case23_chicken(&actions, 7)];
    let no_npcs: [script::native::snapshot_source::SceneEntityInput<'_>; 0] = [];
    for tick in 1..=12 {
        let mut snap = ready_snapshot();
        snap.tick = tick;
        snap.npcs = &chickens;
        post_snapshot_input(&iso, &snap);
        iso.on_game_tick(tick);
        let _ = iso.probe("true");
    }
    assert!(
        iso.drain_interacts().iter().any(|request| matches!(
            request,
            script::interact::InteractReq::Npc {
                name,
                action,
                index: Some(7),
            } if name == "Chicken" && action == "Attack"
        )),
        "the notification is reached only after the real fight attacks"
    );
    for tick in 13..=24 {
        let mut snap = ready_snapshot();
        snap.tick = tick;
        snap.npcs = &no_npcs;
        post_snapshot_input(&iso, &snap);
        iso.on_game_tick(tick);
        let _ = iso.probe("true");
        if iso.probe("__killError").unwrap().is_string() {
            break;
        }
    }
    assert_eq!(iso.probe("__killCalls").unwrap(), 1);
    let error = iso.probe("__killError").unwrap();
    assert!(
        error
            .as_str()
            .is_some_and(|message| message.contains("not impl")),
        "the ignored synchronous notification Promise must fail rather than be awaited: {error:?}"
    );
    iso.join();
}

/// §28.7 case 23: `eatOnce` is an awaited/used member; the actual Hunt
/// consumer treats an awaited numeric zero as false and yields before Attack.
#[test]
fn seat_case_23_hunt_eat_once_uses_the_awaited_zero() {
    let src = r#"
import { Fight } from '../../api/combat/hunting/combat.js';
const site = {
    key: 'case-23-eat-once',
    target: 'Chicken',
    boxes: [{ minX: 3210, maxX: 3230, minZ: 3210, maxZ: 3230, level: 0 }],
    meleeAnchor: { x: 3222, z: 3222, level: 0 },
};
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__eatCalls = 0;
        globalThis.__done = false;
        globalThis.__error = null;
        const host = {
            hpFraction() { return 1; },
            hasFood() { return true; },
            needEat() { return true; },
            eatOnce() {
                globalThis.__eatCalls++;
                return Promise.resolve(0);
            },
        };
        try {
            await new Fight(host, site).execute();
            globalThis.__done = true;
        } catch (error) {
            globalThis.__error = String(error && error.message || error);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let actions = ["Attack".to_string()];
    let chickens = [case23_chicken(&actions, 9)];
    for tick in 1..=4 {
        let mut snap = ready_snapshot();
        snap.tick = tick;
        snap.npcs = &chickens;
        post_snapshot_input(&iso, &snap);
        iso.on_game_tick(tick);
        let _ = iso.probe("true");
    }
    assert_eq!(iso.probe("__eatCalls").unwrap(), 1);
    assert_eq!(iso.probe("__done").unwrap(), true);
    assert_eq!(iso.probe("__error").unwrap(), serde_json::Value::Null);
    assert!(
        iso.drain_interacts().is_empty(),
        "eatOnce's awaited zero must stop before the posted Chicken is attacked"
    );
    iso.join();
}

/// §28.7 case 23: a throwing Hunt ask keeps the exact thrown V8 value.
#[test]
fn seat_case_23_hunt_ask_throw_preserves_value_identity() {
    let src = r#"
import { Fight } from '../../api/combat/hunting/combat.js';
const site = { key: 'case-23-ask-throw', target: 'Chicken' };
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__marker = { case: 23 };
        globalThis.__same = false;
        const host = {
            hpFraction() { throw globalThis.__marker; },
        };
        try {
            await new Fight(host, site).execute();
        } catch (error) {
            globalThis.__same = error === globalThis.__marker;
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let snap = ready_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("true");
    iso.on_game_tick(2);
    assert_eq!(
        iso.probe("__same").unwrap(),
        true,
        "the product Fight promise must reject with the value thrown by hpFraction"
    );
    iso.join();
}

/// §28.7 case 23: a Promise returned from the synchronous Hunt `hpFraction`
/// ask is rejected as `not impl`, rather than implicitly awaited.
#[test]
fn seat_case_23_hunt_sync_ask_does_not_await_a_promise() {
    let src = r#"
import { Fight } from '../../api/combat/hunting/combat.js';
const site = { key: 'case-23-ask-promise', target: 'Chicken' };
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__message = '';
        const host = {
            hpFraction() { return Promise.resolve(0.75); },
        };
        try {
            await new Fight(host, site).execute();
        } catch (error) {
            globalThis.__message = String(error && error.message || error);
        }
    }
}
"#;
    let iso = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let snap = ready_snapshot();
    post_snapshot_input(&iso, &snap);
    iso.on_game_tick(1);
    let _ = iso.probe("true");
    iso.on_game_tick(2);
    let message = iso.probe("__message").unwrap();
    assert!(
        message
            .as_str()
            .is_some_and(|message| message.contains("not impl")),
        "the actual Hunt ask must reject its returned Promise: {message:?}"
    );
    iso.join();
}

/// §28.7 case 23: PeriodicBank calls the sync `deposit` matcher and
/// `commonJunk` member through runMachine. A Promise is truthy at the latter
/// call site, so its `false` resolution still includes Strange fruit.
#[test]
fn seat_case_23_periodic_bank_common_junk_promise_is_truthy() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { PeriodicBank } from '../../api/tasks/PeriodicBank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__picked = [];
        globalThis.__error = null;
        const task = new PeriodicBank({
            setStatus() { return Promise.resolve('ignored'); },
            commonJunk() { return Promise.resolve(false); },
            deposit(name) {
                globalThis.__picked.push(name);
                return false;
            },
        });
        try {
            await task.execute();
        } catch (error) {
            globalThis.__error = String(error && error.message || error);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let ops = deposit_ops();
    let side = [side_row(1963, Some("Strange fruit"), 1, &ops, 0)];
    let pack = [pack_row(1963, Some("Strange fruit"), 1, 0)];
    let mut input = base_snapshot();
    input.inv = &pack;
    input.inv_size = 28;
    input.bank_side = &side;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__picked").unwrap(),
        serde_json::json!(["Strange fruit"]),
        "periodic bank error: {:?}",
        slot.probe("__error"),
    );
    assert_eq!(slot.probe("__error").unwrap(), serde_json::Value::Null);
    let actions = slot.take_actions();
    assert_eq!(actions.len(), 1);
    assert!(matches!(
        bank_interaction(&actions[0]),
        script::interact::InteractReq::InvButton {
            id: 1963,
            slot: 0,
            component: SIDE_GRID,
            operation: 4,
            bank_generation,
        } if *bank_generation == snapshot.bank_session_generation()
    ));
    accept_bank_interaction(&mut slot, &actions[0], 1, true);
    input.inv = &[];
    input.bank_side = &[];
    tick_bank_slot(&mut slot, &mut input, 2, 2, SIDE_ROOT, &mut snapshot);
    assert!(slot.take_actions().is_empty());
    assert_eq!(slot.probe("__error").unwrap(), serde_json::Value::Null);
    slot.stop();
}

/// §28.7 case 23: call-sync PeriodicBank options treat Promise objects as
/// values. In particular a destination Promise has no tile, so the family
/// requests native bank selection instead of walking to the Promise's result.
#[test]
fn seat_case_23_periodic_bank_destination_promise_is_not_awaited() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { PeriodicBank } from '../../api/tasks/PeriodicBank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__calls = { status: 0, destination: 0, common: 0, returnTo: 0 };
        globalThis.__logMessages = [];
        globalThis.__done = false;
        globalThis.__error = null;
        const task = new PeriodicBank({
            setStatus() {
                globalThis.__calls.status++;
                return Promise.resolve('ignored');
            },
            destination() {
                globalThis.__calls.destination++;
                return Promise.resolve({ x: 4000, z: 4000, level: 0 });
            },
            commonJunk() {
                globalThis.__calls.common++;
                return Promise.resolve(false);
            },
            returnTo() {
                globalThis.__calls.returnTo++;
                return Promise.resolve({ x: 4001, z: 4001, level: 0 });
            },
            deposit() { return false; },
            log(message) {
                globalThis.__logMessages.push(message);
                return Promise.resolve('ignored');
            },
        });
        try {
            await task.execute();
            globalThis.__done = true;
        } catch (error) {
            globalThis.__error = String(error && error.message || error);
        }
    }
}
"#;
    let bank_tile = api::snapshot::WorldTile {
        x: 4000,
        z: 4000,
        level: 0,
    };
    let banks = std::sync::Arc::new(api::named_banks::NamedBankFacts::from_banks(vec![
        api::named_banks::NamedBank::new("Fallback bank", bank_tile),
    ]));
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, banks);
    let mut input = ready_snapshot();
    input.here = Some(script::native::snapshot_source::TileInput {
        x: 100,
        z: 100,
        level: 0,
    });
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    let calls = slot.probe("__calls").unwrap();
    assert_eq!(calls["status"], 1);
    assert_eq!(calls["destination"], 1);
    assert_eq!(calls["common"], 1);
    assert_eq!(calls["returnTo"], 1);
    let actions = slot.take_actions();
    let [pick] = actions.as_slice() else {
        panic!(
            "a destination Promise is not a tile; expected native bank selection, got {} actions",
            actions.len()
        );
    };
    let script::native::HostEffect::BankPick(request) = &pick.effect else {
        panic!("a destination Promise is not a tile; expected native bank selection");
    };
    assert_eq!(request.eligible.as_ref(), [0]);
    assert_eq!(
        request.from,
        api::snapshot::WorldTile {
            x: 100,
            z: 100,
            level: 0,
        }
    );
    assert_eq!(slot.probe("__done").unwrap(), serde_json::json!(false));

    let authority = pick.authority();
    slot.slot.complete_native_bank_pick(
        &authority,
        script::native_bank::BankPickReceipt {
            request_id: pick.request_id.get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: pick.run(),
                tick: 1,
                sequence: 1,
            },
            outcome: script::native_bank::BankPickOutcome::NoCandidate {
                detail: std::sync::Arc::from("bank selection failed: NoPath"),
            },
        },
    );
    for tick in 2..=6 {
        tick_bank_slot(&mut slot, &mut input, tick, -1, -1, &mut snapshot);
        for action in slot.take_actions() {
            let script::native::HostEffect::Walk(request) = &action.effect else {
                panic!("the air fallback must walk to its captured bank");
            };
            assert_eq!(request.target, bank_tile);
            accept_bank_walk(&mut slot, &action, tick);
            input.here = Some(script::native::snapshot_source::TileInput {
                x: bank_tile.x,
                z: bank_tile.z,
                level: bank_tile.level,
            });
        }
        if slot.probe("__done").unwrap().as_bool() == Some(true) {
            break;
        }
    }
    assert_eq!(slot.probe("__done").unwrap(), serde_json::json!(true));
    assert_eq!(slot.probe("__error").unwrap(), serde_json::Value::Null);
    assert_eq!(
        slot.probe("__logMessages").unwrap(),
        serde_json::json!([
            "no usable 'Bank booth' in the scene",
            "periodic bank: no bank reachable — will retry later",
        ])
    );
    slot.stop();
}

/// §28.7 case 23: the PeriodicBank call-sync path rejects a throwing hook
/// with that exact object, rather than converting it to a message.
#[test]
fn seat_case_23_periodic_bank_sync_throw_preserves_value_identity() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { PeriodicBank } from '../../api/tasks/PeriodicBank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__marker = { case: 23, path: 'call-sync' };
        globalThis.__same = false;
        globalThis.__calls = 0;
        const task = new PeriodicBank({
            setStatus() {
                globalThis.__calls++;
                throw globalThis.__marker;
            },
        });
        try {
            await task.execute();
        } catch (error) {
            globalThis.__same = error === globalThis.__marker;
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, -1, -1, &mut snapshot);
    assert_eq!(slot.probe("__calls").unwrap(), serde_json::json!(1));
    assert_eq!(
        slot.probe("__same").unwrap(),
        serde_json::json!(true),
        "PeriodicBank's product promise must reject with the call-sync hook's object"
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

/// §28.7 case 23: a non-undefined value from the awaited/ignored
/// PeriodicBank afterDeposit hook is discarded; the run waits one settle tick
/// and completes normally.
#[test]
fn seat_case_23_periodic_bank_after_deposit_false_is_ignored() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { PeriodicBank } from '../../api/tasks/PeriodicBank.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case23Started) return;
        globalThis.__case23Started = true;
        globalThis.__afterCalls = 0;
        globalThis.__done = false;
        globalThis.__error = null;
        const task = new PeriodicBank({
            setStatus() { return Promise.resolve('ignored'); },
            deposit() { return false; },
            afterDeposit() {
                globalThis.__afterCalls++;
                return new Promise((resolve) => {
                    globalThis.__releaseAfter = resolve;
                });
            },
        });
        try {
            await task.execute();
            globalThis.__done = true;
        } catch (error) {
            globalThis.__error = String(error && error.message || error);
        }
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.inv_size = 28;
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    let mut tick = 0;
    for next_tick in 1..=4 {
        tick = next_tick;
        tick_bank_slot(
            &mut slot,
            &mut input,
            tick,
            tick as i64,
            SIDE_ROOT,
            &mut snapshot,
        );
        if slot.probe("__afterCalls").unwrap().as_i64() == Some(1) {
            break;
        }
    }
    assert_eq!(slot.probe("__afterCalls").unwrap(), serde_json::json!(1));
    assert_eq!(slot.probe("__done").unwrap(), serde_json::json!(false));
    slot.probe("__releaseAfter(false)").unwrap();

    tick += 1;
    tick_bank_slot(
        &mut slot,
        &mut input,
        tick,
        tick as i64,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert_eq!(
        slot.probe("__done").unwrap(),
        serde_json::json!(false),
        "afterDeposit's settled value is ignored, then the run waits its settle tick"
    );
    tick += 1;
    tick_bank_slot(
        &mut slot,
        &mut input,
        tick,
        tick as i64,
        SIDE_ROOT,
        &mut snapshot,
    );
    assert_eq!(slot.probe("__afterCalls").unwrap(), serde_json::json!(1));
    assert_eq!(slot.probe("__done").unwrap(), serde_json::json!(true));
    assert_eq!(slot.probe("__error").unwrap(), serde_json::Value::Null);
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

/// §28.7 case 11 and case 23: a delayed rejection from bankNearest's
/// awaited/ignored afterDeposit hook remains a failure with the same V8 value.
#[test]
fn seat_case_11_bank_nearest_after_deposit_delayed_throw_preserves_identity() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__case11Started) return;
        globalThis.__case11Started = true;
        globalThis.__marker = { case: 11, path: 'afterDeposit' };
        globalThis.__afterCalls = 0;
        globalThis.__same = false;
        globalThis.__unexpected = false;
        Banking.bankNearest({
            afterDeposit() {
                globalThis.__afterCalls++;
                return new Promise((_, reject) => {
                    globalThis.__rejectAfter = () => reject(globalThis.__marker);
                });
            },
        }).then(
            () => { globalThis.__unexpected = true; },
            (error) => { globalThis.__same = error === globalThis.__marker; },
        );
    }
}
"#;
    let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
    let mut input = base_snapshot();
    input.bank_open = true;
    input.bank_loaded = true;
    input.bank_generation = 7;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
    assert_eq!(slot.probe("__afterCalls").unwrap(), serde_json::json!(1));
    assert_eq!(slot.probe("__same").unwrap(), serde_json::json!(false));
    slot.probe("__rejectAfter()").unwrap();

    tick_bank_slot(&mut slot, &mut input, 2, 2, SIDE_ROOT, &mut snapshot);
    tick_bank_slot(&mut slot, &mut input, 3, 3, SIDE_ROOT, &mut snapshot);
    assert_eq!(
        slot.probe("__same").unwrap(),
        serde_json::json!(true),
        "the awaited bank hook's rejection object must reach the caller unchanged"
    );
    assert_eq!(
        slot.probe("__unexpected").unwrap(),
        serde_json::json!(false)
    );
    assert!(slot.take_actions().is_empty());
    slot.stop();
}

#[test]
fn bank_nearest_pause_and_kept_reconnect_revalidate_return_follow_without_repeating_hooks() {
    if !crate::local_game_data::local_game_data_available(289) {
        return;
    }

    for reconnect in [false, true] {
        let src = r#"
import { Banking } from '../../api/bank/Banking.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__settled = 0;
        globalThis.__afterCalls = 0;
        globalThis.__result = await Banking.bankNearest({
            returnTo: { x: 3252, z: 3222, level: 0 },
            afterDeposit() { globalThis.__afterCalls++; },
        });
        globalThis.__settled++;
    }
}
"#;
        let mut slot = new_bank_slot(src, LoadShape::CompatClass, empty_named_banks());
        let mut input = ready_snapshot();
        input.bank_open = true;
        input.bank_loaded = true;
        input.bank_generation = 7;
        let mut snapshot = api::snapshot::GameSnapshot::new();
        tick_bank_slot(&mut slot, &mut input, 1, 1, SIDE_ROOT, &mut snapshot);
        assert_eq!(slot.probe("__afterCalls").unwrap(), serde_json::json!(1));
        tick_bank_slot(&mut slot, &mut input, 2, 1, SIDE_ROOT, &mut snapshot);
        let actions = slot.take_actions();
        let [first] = actions.as_slice() else {
            panic!("the settled bank trip must start exactly one return follow");
        };
        let script::native::HostEffect::Walk(first_request) = &first.effect else {
            panic!("returnTo must use the native walk primitive");
        };
        assert_eq!(first_request.target.x, 3252);
        assert_eq!(first_request.target.z, 3222);
        assert_eq!(first_request.radius, 6);
        let first_authority = first.authority();
        if reconnect {
            slot.reconnect_session_work();
            assert!(
                !first_authority.live(),
                "the old session is irrevocably fenced"
            );
            accept_bank_walk(&mut slot, first, 2);
            input.hold = true;
        } else {
            slot.slot.pause();
            assert!(
                first_authority.live(),
                "Pause retains the bank continuation"
            );
            slot.slot.complete_native_walk(
                &first_authority,
                script::native::WalkReceipt {
                    goal: None,
                    request_id: first.request_id.get(),
                    evidence: api::quest_progress::EvidenceStamp {
                        run: first.run(),
                        tick: 2,
                        sequence: 2,
                    },
                    end: script::native::WalkEnd::Cancelled,
                    blocked: None,
                    detail: None,
                    refusal: None,
                    assessment: None,
                    escape: None,
                    prereq_allow: None,
                },
            );
        }
        for tick in 3..=4 {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            assert!(
                slot.take_actions().is_empty(),
                "a paused or held trip emits no follow"
            );
            assert_eq!(slot.probe("__settled").unwrap(), serde_json::json!(0));
        }
        input.hold = false;
        if !reconnect {
            slot.slot.resume();
        }
        let mut resumed = Vec::new();
        for tick in 5..=6 {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            resumed.extend(slot.take_actions());
        }
        let [next] = resumed.as_slice() else {
            panic!("Resume must revalidate and re-arm the return follow exactly once");
        };
        let script::native::HostEffect::Walk(next_request) = &next.effect else {
            panic!("Resume must not replay a bank click or callback");
        };
        assert_eq!(next_request.target, first_request.target);
        assert_eq!(next_request.radius, first_request.radius);
        assert_ne!(
            (next.run(), next.request_id),
            (first.run(), first.request_id),
            "a resumed follow must have fresh scoped request authority"
        );
        assert_eq!(next.run().session != first.run().session, reconnect);
        assert!(
            !first_authority.live(),
            "the interrupted follow's authority is retired"
        );
        assert_eq!(slot.probe("__afterCalls").unwrap(), serde_json::json!(1));
        assert_eq!(slot.probe("__settled").unwrap(), serde_json::json!(0));
        accept_bank_walk(&mut slot, next, 6);
        input.here = Some(script::native::snapshot_source::TileInput {
            x: 3252,
            z: 3222,
            level: 0,
        });
        for tick in 7..=8 {
            tick_bank_slot(&mut slot, &mut input, tick, 1, SIDE_ROOT, &mut snapshot);
            assert!(slot.take_actions().is_empty());
        }
        assert_eq!(slot.probe("__result").unwrap(), serde_json::json!(true));
        assert_eq!(slot.probe("__settled").unwrap(), serde_json::json!(1));
        assert_eq!(slot.probe("__afterCalls").unwrap(), serde_json::json!(1));
        slot.stop();
    }
}

#[path = "load_isolate/seat_product_cases.rs"]
mod seat_product_cases;
