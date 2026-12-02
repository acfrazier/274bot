use api::identity::RequestId;
use api::local_state::{
    AccountKey, ContentScope, DomainEdit, DomainIdentity, DomainLease, ErrorCode, LocalStateDomain,
    LocalStatePort, StoreVersion, SubmitReceipt, WriteSettlement,
};
use script::local_state::{SlotState, StatePort};
use script::surface::{RuntimeControlRequest, RuntimeRunState, ScriptRuntimeContext};
use script_js::{LoadIsolate, LoadShape};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn spawn(src: &str) -> LoadIsolate {
    LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![])
        .expect("spawn compatibility runtime test isolate")
}

fn bot(imports: &str, body: &str) -> String {
    format!(
        r#"
{imports}
export default class T extends LoopingBot {{
    loop() {{
        if (globalThis.__done) return;
        globalThis.__done = true;
        {body}
    }}
}}
"#
    )
}
fn async_bot(imports: &str, body: &str) -> String {
    format!(
        r#"
{imports}
export default class T extends LoopingBot {{
    async loop() {{
        if (globalThis.__done) return;
        globalThis.__done = true;
        {body}
    }}
}}
"#
    )
}

fn run(src: &str, expr: &str) -> serde_json::Value {
    let iso = spawn(src);
    iso.on_game_tick(1);
    let value = iso.probe(expr).expect("read compatibility runtime probe");
    iso.join();
    value
}
fn script_run_context(
    state: RuntimeRunState,
    source_identity: Option<&str>,
) -> Arc<ScriptRuntimeContext> {
    let context = Arc::new(ScriptRuntimeContext::new(29));
    context.set_state(state);
    context.set_source_identity(source_identity.map(str::to_owned));
    context
}

fn run_with_context(
    src: &str,
    expr: &str,
    context: Arc<ScriptRuntimeContext>,
) -> serde_json::Value {
    let iso = spawn(src);
    iso.bind_runtime_context(context);
    iso.on_game_tick(1);
    let value = iso
        .probe(expr)
        .expect("read compatibility runtime context probe");
    iso.join();
    value
}

#[derive(Default)]
struct RuntimeSettingsPort {
    next_request: AtomicU64,
    values: Mutex<HashMap<(String, String), String>>,
}

impl LocalStatePort for RuntimeSettingsPort {
    fn lease(&self, identity: &DomainIdentity) -> Result<DomainLease, ErrorCode> {
        Err(ErrorCode::NotReady {
            domain: identity.domain(),
        })
    }

    fn runtime_setting_raw(
        &self,
        identity: &DomainIdentity,
        namespace: &str,
        key: &str,
    ) -> Result<Option<String>, ErrorCode> {
        if identity.domain() != LocalStateDomain::ScriptRuntimeSettings {
            return Err(ErrorCode::Validation {
                domain: identity.domain(),
                reason: api::local_state::ValidationReason::Identity,
            });
        }
        Ok(self
            .values
            .lock()
            .expect("runtime settings test mutex is not poisoned")
            .get(&(namespace.to_owned(), key.to_owned()))
            .cloned())
    }

    fn submit(&self, edit: DomainEdit) -> SubmitReceipt {
        let domain = edit.identity().domain();
        let DomainEdit::ScriptRuntimeSettings(edit) = edit else {
            return SubmitReceipt::Refused(ErrorCode::Busy { domain });
        };
        self.values
            .lock()
            .expect("runtime settings test mutex is not poisoned")
            .insert(
                (edit.namespace().to_owned(), edit.key().to_owned()),
                edit.raw().to_owned(),
            );
        let raw = self.next_request.fetch_add(1, Ordering::Relaxed) + 1;
        SubmitReceipt::Accepted {
            request: RequestId::isolate(raw).expect("construct runtime settings request ID"),
        }
    }

    fn observe(&self, _request: RequestId) -> Option<WriteSettlement> {
        None
    }
}

impl StatePort for RuntimeSettingsPort {
    fn lease_version(&self, identity: &DomainIdentity) -> Result<StoreVersion, ErrorCode> {
        Err(ErrorCode::NotReady {
            domain: identity.domain(),
        })
    }
}

fn runtime_settings_state() -> Arc<SlotState> {
    let port = Arc::new(RuntimeSettingsPort::default());
    Arc::new(SlotState::new(
        port,
        AccountKey::try_new("local-289", "runtime").expect("construct test account key"),
        ContentScope::try_new(api::selected::ClientRevision::R289, "compat-runtime")
            .expect("construct test content scope"),
    ))
}

fn run_with_local_state(src: &str, expr: &str, state: Arc<SlotState>) -> serde_json::Value {
    let iso =
        LoadIsolate::spawn_with_local_state(src.to_string(), LoadShape::CompatClass, vec![], state)
            .expect("spawn compatibility local-state isolate");
    iso.on_game_tick(1);
    let value = iso
        .probe(expr)
        .expect("read compatibility local-state probe");
    iso.join();
    value
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__stepoffcandidates__contract() {
    let src = bot(
        "import { stepOffCandidates } from '../../runtime/randomevents/eventEvade.js';",
        r#"
const from = { x: 10, z: 20, level: 2 };
const before = JSON.stringify(from);
let candidates = null;
let error = null;
try {
    candidates = stepOffCandidates(from, { x: 6, z: 18 });
} catch (caught) {
    error = String(caught);
}
globalThis.__facts = {
    candidates,
    error,
    callbackType: typeof globalThis.__rs2b0t_step_off_candidates,
    inputUnchanged: JSON.stringify(from) === before,
};
"#,
    );
    let facts = run(&src, "globalThis.__facts");
    assert_eq!(facts["callbackType"], "function");
    assert_eq!(
        facts["error"],
        serde_json::Value::Null,
        "stepOffCandidates failed: {}",
        facts["error"]
    );
    assert_eq!(
        facts["candidates"],
        serde_json::json!([
            { "x": 11, "z": 20, "level": 2 },
            { "x": 11, "z": 21, "level": 2 },
            { "x": 11, "z": 19, "level": 2 },
            { "x": 10, "z": 21, "level": 2 },
            { "x": 10, "z": 19, "level": 2 },
            { "x": 9, "z": 21, "level": 2 },
            { "x": 9, "z": 20, "level": 2 },
            { "x": 9, "z": 19, "level": 2 },
        ]),
        "candidates are the eight east-first compass neighbors, sorted by descending Chebyshev distance with stable ties"
    );
    assert_eq!(facts["inputUnchanged"], true, "the input tile is preserved");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__settingsstore_save__contract() {
    let src = bot(
        "import { SettingsStore } from '../../runtime/Settings.js';",
        r#"
const seen = [];
SettingsStore.onChange((name, key, raw) => {
    seen.push([name, key, raw, SettingsStore.saved(name, key)]);
});
SettingsStore.save('WalkTo', 'destination', 'false');
globalThis.__settings = {
    seen,
    saved: SettingsStore.saved('WalkTo', 'destination'),
    missing: SettingsStore.saved('WalkTo', 'missing'),
};
"#,
    );
    let facts = run_with_local_state(&src, "__settings", runtime_settings_state());
    assert_eq!(
        facts,
        serde_json::json!({
            "seen": [["WalkTo", "destination", "false", "false"]],
            "saved": "false",
        }),
        "the accepted raw value is visible before synchronous listeners run and remains a string"
    );
}
#[test]
fn compat_v1_runtime_settingsstore_resolve_uses_scoped_raw_values() {
    let src = bot(
        "import { SettingsBag, SettingsStore } from '../../runtime/Settings.js';",
        r#"
globalThis.__rs2b0t_host = {
    settingsBag: {
        destination: 'Lumbridge',
        amount: 3,
        enabled: false,
        targets: ['Lumbridge'],
        tile: { x: 9, z: 9, level: 0 },
        fallback: 'host-value',
    },
};
const schema = {
    destination: {
        type: 'string',
        default: 'Draynor',
        options: ['Lumbridge', 'Map pick'],
    },
    amount: { type: 'number', default: 2, min: 0, max: 10 },
    enabled: { type: 'boolean', default: false },
    targets: {
        type: 'string[]',
        default: ['Lumbridge'],
        options: ['Lumbridge', 'Draynor'],
    },
    tile: { type: 'tile', default: { x: 1, z: 2, level: 0 } },
    fallback: { type: 'string', default: 'schema-value' },
};
SettingsStore.save('WalkTo', 'destination', ' Map PICK ');
SettingsStore.save('WalkTo', 'amount', '12');
SettingsStore.save('WalkTo', 'enabled', ' yes ');
SettingsStore.save('WalkTo', 'targets', 'Draynor, unknown, LUMBRIDGE,draynor');
SettingsStore.save('WalkTo', 'tile', '3221,3218,2');
const resolved = SettingsStore.resolve('WalkTo', schema);
const tile = new SettingsBag(resolved).tile('tile');
globalThis.__settings = {
    destination: resolved.destination,
    destinationRaw: SettingsStore.saved('WalkTo', 'destination'),
    amount: resolved.amount,
    enabled: resolved.enabled,
    targets: resolved.targets,
    tile: tile && { x: tile.x, z: tile.z, level: tile.level },
    fallback: resolved.fallback,
    fallbackRaw: SettingsStore.saved('WalkTo', 'fallback') ?? '<undefined>',
};
"#,
    );
    let facts = run_with_local_state(&src, "__settings", runtime_settings_state());
    assert_eq!(
        facts,
        serde_json::json!({
            "destination": "Map pick",
            "destinationRaw": " Map PICK ",
            "amount": 10,
            "enabled": true,
            "targets": ["Draynor", "Lumbridge", "Draynor"],
            "tile": { "x": 3221, "z": 3218, "level": 2 },
            "fallback": "schema-value",
            "fallbackRaw": "<undefined>",
        }),
        "resolve uses exact box-scoped raw values, parses each SettingDef type, and falls back to schema defaults instead of the per-card bag"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__settingsstore_onchange__contract() {
    let src = bot(
        "import { SettingsStore } from '../../runtime/Settings.js';",
        r#"
const seen = [];
const first = (name, key, raw) => seen.push(`first:${name}:${key}:${raw}`);
const throws = (name, key, raw) => {
    seen.push(`throws:${name}:${key}:${raw}`);
    throw new Error('listener failure');
};
const last = (name, key, raw) => seen.push(`last:${name}:${key}:${raw}`);
const unsubscribeFirst = SettingsStore.onChange(first);
SettingsStore.onChange(first);
SettingsStore.onChange(throws);
SettingsStore.onChange(last);
SettingsStore.save('one', 'key', 'raw-one');
const firstSave = seen.slice();
unsubscribeFirst();
SettingsStore.save('two', 'key', 'raw-two');
globalThis.__settings = { firstSave, secondSave: seen.slice(firstSave.length) };
"#,
    );
    let facts = run_with_local_state(&src, "__settings", runtime_settings_state());
    assert_eq!(
        facts,
        serde_json::json!({
            "firstSave": [
                "first:one:key:raw-one",
                "throws:one:key:raw-one",
                "last:one:key:raw-one",
            ],
            "secondSave": [
                "throws:two:key:raw-two",
                "last:two:key:raw-two",
            ],
        }),
        "the bounded Set preserves insertion order, ignores callback exceptions, and honors unsubscribe"
    );
}
#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptregistry__contract() {
    let src = bot(
        "import { ScriptRegistry } from '../../runtime/ScriptRegistry.js';",
        r#"
const firstCreate = () => ({ id: 1 });
const secondCreate = () => ({ id: 2 });
const first = { name: 'first', description: 'old', create: firstCreate };
const second = { name: 'second', create: secondCreate };
const replacement = { name: 'first', description: 'new', create: secondCreate };
ScriptRegistry.register(first);
ScriptRegistry.register(second);
ScriptRegistry.register(replacement);
const listed = ScriptRegistry.list();
globalThis.__registry = {
    names: listed.map((meta) => meta.name),
    description: ScriptRegistry.get('first').description,
    sameMetadata: ScriptRegistry.get('first') === replacement,
    sameCreate: ScriptRegistry.get('second').create === secondCreate,
    missing: ScriptRegistry.get('missing') === undefined,
};
"#,
    );
    assert_eq!(
        run(&src, "__registry"),
        serde_json::json!({
            "names": ["first", "second"],
            "description": "new",
            "sameMetadata": true,
            "sameCreate": true,
            "missing": true,
        }),
        "native registry metadata preserves callback identity, insertion order and replacement semantics"
    );
}

fn assert_export_removed(module: &str, name: &str) {
    for (path, contents) in [
        ("index.d.ts", include_str!("../compat-js/index.d.ts")),
        ("modules.json", include_str!("../compat-js/modules.json")),
        (
            "abi-contract.json",
            include_str!("../compat-js/abi-contract.json"),
        ),
        ("overlay.json", include_str!("../compat-js/overlay.json")),
        (
            "overlay-not-impl.json",
            include_str!("../compat-js/overlay-not-impl.json"),
        ),
        (
            "overlay-scene.json",
            include_str!("../compat-js/overlay-scene.json"),
        ),
        (
            "overlay-native.json",
            include_str!("../compat-js/overlay-native.json"),
        ),
    ] {
        assert!(
            !contents.contains(name),
            "{path} still promises removed export {name}"
        );
    }
    let src = bot(&format!("import {{ {name} }} from '{module}';"), "");
    let iso = LoadIsolate::spawn(src, LoadShape::CompatClass, vec![])
        .expect("spawn isolate for removed compatibility export");
    let deadline = Instant::now() + Duration::from_secs(10);
    let error = loop {
        match iso.poll_ready() {
            script_js::Ready::Failed(error) => break error,
            script_js::Ready::Ready => {
                iso.join();
                panic!("importing removed {name} linked");
            }
            script_js::Ready::Pending if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            script_js::Ready::Pending => panic!("isolate setup timed out importing {name}"),
        }
    };
    iso.join();
    assert!(
        error.contains(name),
        "the link error names removed {name}: {error}"
    );
}

#[test]
fn compat_v1_runtime_cut_exports_preserve_supported_siblings() {
    let src = bot(
        r#"
import { RunManager } from '../../runtime/RunManager.js';
import { ScriptRunner } from '../../runtime/ScriptRunner.js';
import { SettingsBag, SettingsStore } from '../../runtime/Settings.js';
"#,
        r#"
const bag = SettingsStore.globalBag();
globalThis.__facts = {
    runOverride: typeof RunManager.override,
    stop: typeof ScriptRunner.stop,
    paintControls: typeof ScriptRunner.paintControls,
    save: typeof SettingsStore.save,
    onChange: typeof SettingsStore.onChange,
    saved: typeof SettingsStore.saved,
    displayString: typeof SettingsStore.displayString,
    resolve: typeof SettingsStore.resolve,
    globalBag: bag instanceof SettingsBag,
    bool: typeof bag.bool,
};
"#,
    );
    let facts = run(&src, "__facts");
    assert_eq!(facts["runOverride"], "function");
    assert_eq!(facts["stop"], "function");
    assert_eq!(facts["paintControls"], "function");
    assert_eq!(facts["save"], "function");
    assert_eq!(facts["onChange"], "function");
    assert_eq!(facts["saved"], "function");
    assert_eq!(facts["displayString"], "function");
    assert_eq!(facts["resolve"], "function");
    assert_eq!(facts["globalBag"], true);
    assert_eq!(facts["bool"], "function");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__resolverunpolicy__removed() {
    assert_export_removed("../../runtime/RunManager.js", "resolveRunPolicy");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__shouldenablerun__removed() {
    assert_export_removed("../../runtime/RunManager.js", "shouldEnableRun");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__loopreadyordetached__removed() {
    assert_export_removed("../../runtime/ScriptRunner.js", "loopReadyOrDetached");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__stopreasonof__removed() {
    assert_export_removed("../../runtime/ScriptRunner.js", "stopReasonOf");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__settingoptionlabel__removed() {
    assert_export_removed("../../runtime/Settings.js", "settingOptionLabel");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__global_settings_core__removed() {
    assert_export_removed("../../runtime/Settings.js", "GLOBAL_SETTINGS_CORE");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__nav_settings__removed() {
    assert_export_removed("../../runtime/Settings.js", "NAV_SETTINGS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__global_settings__removed() {
    assert_export_removed("../../runtime/Settings.js", "GLOBAL_SETTINGS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__map_picker_settings_ns__removed() {
    assert_export_removed("../../runtime/Settings.js", "MAP_PICKER_SETTINGS_NS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__map_picker_settings__removed() {
    assert_export_removed("../../runtime/Settings.js", "MAP_PICKER_SETTINGS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__loadout_settings_ns__removed() {
    assert_export_removed("../../runtime/Settings.js", "LOADOUT_SETTINGS_NS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__loadout_settings__removed() {
    assert_export_removed("../../runtime/Settings.js", "LOADOUT_SETTINGS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__price_book_settings_ns__removed() {
    assert_export_removed("../../runtime/Settings.js", "PRICE_BOOK_SETTINGS_NS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this removal test")]
fn compat_v1_runtime__price_book_settings__removed() {
    assert_export_removed("../../runtime/Settings.js", "PRICE_BOOK_SETTINGS");
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__bothost_addframelistener__contract() {
    let no_listener = bot(
        "import { BotHost } from '../../runtime/BotHost.js';",
        "globalThis.__frames = 0;",
    );
    let mut empty = spawn(&no_listener);
    empty.on_game_tick(1);
    assert!(
        !empty.test_client_frame(),
        "zero listeners do not queue frames"
    );
    assert_eq!(empty.probe("__frames").unwrap(), 0);
    empty.join();

    let src = bot(
        r#"
import { BotHost } from '../../runtime/BotHost.js';
import { ScriptRunner } from '../../runtime/ScriptRunner.js';
"#,
        r#"
globalThis.__frames = 0;
globalThis.__subscribe = () => BotHost.addFrameListener(() => ++globalThis.__frames);
globalThis.__unsubscribe = __subscribe();
globalThis.__stop = () => ScriptRunner.stop('frame census stop');
"#,
    );
    let mut iso = spawn(&src);
    iso.on_game_tick(1);
    assert_eq!(
        iso.probe("__frames").unwrap(),
        0,
        "the tick registers the listener before client frames arrive"
    );
    assert!(
        iso.test_client_frame(),
        "one listener receives a client frame"
    );
    assert!(
        iso.test_client_frame(),
        "frames are delivered independently"
    );
    assert_eq!(iso.probe("__frames").unwrap(), 2);

    iso.probe("__unsubscribe()").unwrap();
    assert!(
        !iso.test_client_frame(),
        "removal returns the producer to its zero-listener fast path"
    );
    assert_eq!(iso.probe("__frames").unwrap(), 2);

    iso.probe("__unsubscribe = __subscribe()").unwrap();
    iso.pause();
    assert!(
        iso.test_client_frame(),
        "operator pause parks ScriptRunner work, not BotHost client frames"
    );
    assert_eq!(iso.probe("__frames").unwrap(), 3);
    iso.resume();
    assert!(iso.test_client_frame());
    assert_eq!(iso.probe("__frames").unwrap(), 4);

    iso.probe("__stop()").unwrap();
    iso.on_game_tick(2);
    let deadline = Instant::now() + Duration::from_secs(5);
    while iso.script_stop_receipt().is_none() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        iso.script_stop_receipt().is_some(),
        "stop receipt arrives before joining"
    );
    assert!(
        !iso.test_client_frame(),
        "stopped isolates receive no frames"
    );
    iso.join();
}
#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptrunner_state__contract() {
    let src = bot(
        "import { ScriptRunner } from '../../runtime/ScriptRunner.js';",
        r#"
globalThis.__rs2b0t_host.snapshot = { guardian_active_event: 'abyssal guardian' };
ScriptRunner.ctx.watchdogHold = 'scene-load';
globalThis.__stateFacts = {
    state: ScriptRunner.state,
    watchdogHold: ScriptRunner.ctx.watchdogHold,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__stateFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({ "state": "running", "watchdogHold": "scene-load" }),
        "a host hold does not masquerade as an operator pause"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptrunner_pause__contract() {
    let src = bot(
        "import { ScriptRunner } from '../../runtime/ScriptRunner.js';",
        r#"
ScriptRunner.pause();
globalThis.__pauseFacts = { state: ScriptRunner.state };
"#,
    );
    let context = script_run_context(RuntimeRunState::Running, None);
    let iso = spawn(&src);
    iso.bind_runtime_context(Arc::clone(&context));
    iso.on_game_tick(1);
    let facts = iso.probe("__pauseFacts").unwrap();
    assert_eq!(
        context.snapshot().control_request,
        Some(RuntimeControlRequest::Pause)
    );
    iso.join();
    assert_eq!(
        facts,
        serde_json::json!({ "state": "running" }),
        "pause queues a slot-owned request without claiming acknowledgement"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptrunner_resume__contract() {
    let src = bot(
        "import { ScriptRunner } from '../../runtime/ScriptRunner.js';",
        r#"
ScriptRunner.resume();
globalThis.__resumeFacts = { state: ScriptRunner.state };
"#,
    );
    let context = script_run_context(RuntimeRunState::Paused, None);
    let iso = spawn(&src);
    iso.bind_runtime_context(Arc::clone(&context));
    iso.on_game_tick(1);
    let facts = iso.probe("__resumeFacts").unwrap();
    assert_eq!(
        context.snapshot().control_request,
        Some(RuntimeControlRequest::Resume)
    );
    iso.join();
    assert_eq!(
        facts,
        serde_json::json!({ "state": "paused" }),
        "resume queues a slot-owned request without claiming acknowledgement"
    );
}

/// Upstream `this.log` writes at once. An operator pause parks ticks, so the
/// rows that `onPause` writes must reach the host without waiting for a tick
/// (the WalkTo live cell waited on them before it resumed).
#[test]
fn operator_pause_and_resume_hook_logs_reach_the_host_without_a_tick() {
    let src = r#"
export default class T extends LoopingBot {
    loop() {}
    onPause() { this.log('HOOK:PAUSE'); }
    onResume() { this.log('HOOK:RESUME'); }
}
"#;
    let iso = spawn(src);
    iso.on_game_tick(1);
    iso.probe("true").unwrap();
    let _ = iso.drain_logs();

    iso.pause();
    // Commands run in order, so the hook ran before this probe answers.
    iso.probe("true").unwrap();
    let paused = iso.drain_logs();
    assert_eq!(
        paused.iter().filter(|line| *line == "HOOK:PAUSE").count(),
        1,
        "the pause hook row is delivered once, with no tick: {paused:?}"
    );
    assert!(
        !paused.iter().any(|line| line == "HOOK:RESUME"),
        "{paused:?}"
    );

    iso.resume();
    iso.probe("true").unwrap();
    let resumed = iso.drain_logs();
    assert_eq!(
        resumed,
        vec!["HOOK:RESUME".to_string()],
        "the resume hook row is delivered once, before the next tick"
    );
    iso.join();
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptrunner_ctx__contract() {
    let src = bot(
        "import { ScriptRunner } from '../../runtime/ScriptRunner.js';",
        r#"
globalThis.__rs2b0t_host.snapshot = { guardian_active_event: 'abyssal guardian' };
const context = ScriptRunner.ctx;
context.watchdogHold = 'scene-load';
globalThis.__retainedContext = context;
globalThis.__contextFacts = {
    same: context === ScriptRunner.ctx,
    keys: Object.keys(context),
    state: context.state,
    aborted: context.aborted,
    stopReason: context.stopReason,
    activeEvent: context.activeEvent,
    watchdogHold: context.watchdogHold,
    abortWaitersType: typeof context.abortWaiters,
};
"#,
    );
    let iso = spawn(&src);
    iso.bind_runtime_context(script_run_context(RuntimeRunState::Running, None));
    iso.on_game_tick(1);
    let current = iso.probe("__contextFacts").unwrap();
    iso.bind_runtime_context(Arc::new(ScriptRuntimeContext::new(30)));
    let stale = iso
        .probe(
            r#"({
                state: __retainedContext.state,
                aborted: __retainedContext.aborted,
                stopReason: __retainedContext.stopReason,
                activeEvent: __retainedContext.activeEvent,
                watchdogHold: __retainedContext.watchdogHold,
                abortWaitersReturnsUndefined: __retainedContext.abortWaiters() === undefined,
            })"#,
        )
        .unwrap();
    iso.join();
    assert_eq!(
        current,
        serde_json::json!({
            "same": true,
            "keys": ["state", "aborted", "stopReason", "activeEvent", "watchdogHold", "abortWaiters"],
            "state": "running",
            "aborted": false,
            "stopReason": null,
            "activeEvent": "abyssal guardian",
            "watchdogHold": "scene-load",
            "abortWaitersType": "function",
        }),
        "the active context projects its current generation and owned event"
    );
    assert_eq!(
        stale,
        serde_json::json!({
            "state": "stopped",
            "aborted": true,
            "stopReason": null,
            "activeEvent": null,
            "watchdogHold": null,
            "abortWaitersReturnsUndefined": true,
        }),
        "a retained context cannot observe or mutate the next run"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptrunner_meta__contract() {
    let src = bot(
        r#"
import { ScriptRunner } from '../../runtime/ScriptRunner.js';
import { ScriptRegistry } from '../../runtime/ScriptRegistry.js';
"#,
        r#"
const expected = { name: 'first', create: () => ({}) };
ScriptRegistry.register(expected);
globalThis.__readMeta = () => ScriptRunner.meta;
globalThis.__metaFacts = {
    sameMetadata: ScriptRunner.meta === expected,
    name: ScriptRunner.meta.name,
};
"#,
    );
    let context = script_run_context(RuntimeRunState::Running, Some("catalog:first"));
    let iso = spawn(&src);
    iso.bind_runtime_context(Arc::clone(&context));
    iso.on_game_tick(1);
    let facts = iso.probe("__metaFacts").unwrap();
    context.set_source_identity(Some("catalog:missing".into()));
    let missing = iso.probe("__readMeta() === null").unwrap();
    iso.join();
    assert_eq!(
        facts,
        serde_json::json!({ "sameMetadata": true, "name": "first" }),
        "meta is the exact registered metadata owned by the current catalog run"
    );
    assert_eq!(
        missing, true,
        "an unregistered run identity has no fabricated metadata"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scheduler__contract() {
    let src = bot(
        "import { Scheduler } from '../../runtime/Scheduler.js';",
        "globalThis.__schedulerAbsent = Scheduler.active === null;",
    );
    assert_eq!(
        run(&src, "__schedulerAbsent"),
        true,
        "Scheduler has no active context when no native run is bound"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scheduler_active__contract() {
    let src = bot(
        r#"
import { Scheduler } from '../../runtime/Scheduler.js';
import { ScriptRunner } from '../../runtime/ScriptRunner.js';
"#,
        r#"
globalThis.__schedulerActive = {
    present: Scheduler.active !== null,
    stable: Scheduler.active === Scheduler.active,
    sameAsRunnerContext: Scheduler.active === ScriptRunner.ctx,
    state: Scheduler.active.state,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__schedulerActive",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({
            "present": true,
            "stable": true,
            "sameAsRunnerContext": true,
            "state": "running",
        }),
        "active returns one stable facade for the bound native run"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scheduler_active_abortwaiters__contract() {
    let src = async_bot(
        r#"
import { ScriptActivity } from '../../runtime/ScriptActivity.js';
import { Scheduler } from '../../runtime/Scheduler.js';
import { Execution } from '../../api/execution/Execution.js';
"#,
        r#"
globalThis.__rootWaitOutcome = null;
globalThis.__childWaitOutcome = null;
Execution.delayTicks(99).catch((error) => {
    globalThis.__rootWaitOutcome = error.name;
});
const activity = new ScriptActivity(() => {});
const meta = {
    name: 'WaiterChild',
    settingsSchema: {},
    create: () => new class extends LoopingBot {
        onStart() {
            Execution.delayTicks(99).catch((error) => {
                globalThis.__childWaitOutcome = error.name;
            });
            Scheduler.active.abortWaiters();
        }
    },
};
await activity.start(meta, {});
globalThis.__waiterFacts = {
    pendingRootWaits: globalThis.__rs2b0t_wait_queue().filter((wait) => wait.activityId === null).length,
    pendingChildWaits: globalThis.__rs2b0t_wait_queue().filter((wait) => wait.activityId !== null).length,
    rootOutcome: globalThis.__rootWaitOutcome,
    childOutcome: globalThis.__childWaitOutcome,
    state: Scheduler.active.state,
    aborted: Scheduler.active.aborted,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__waiterFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({
            "pendingRootWaits": 1,
            "pendingChildWaits": 0,
            "rootOutcome": null,
            "childOutcome": "ScriptAborted",
            "state": "running",
            "aborted": false,
        }),
        "the activity-scoped waiter is cancelled exactly once while the parent run and wait survive"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scheduler_active_aborted__contract() {
    let src = bot(
        "import { Scheduler } from '../../runtime/Scheduler.js';",
        "globalThis.__activeAborted = { present: Scheduler.active !== null, aborted: Scheduler.active.aborted, state: Scheduler.active.state };",
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activeAborted",
            script_run_context(RuntimeRunState::Stopping, None),
        ),
        serde_json::json!({ "present": true, "aborted": true, "state": "stopping" }),
        "the active facade reflects native cancellation rather than a host hold"
    );
}
#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity__contract() {
    let src = bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
globalThis.__scriptActivitySurface = {
    constructor: typeof ScriptActivity,
    methods: ['start', 'loop', 'stop', 'interrupt'].every(
        (name) => typeof ScriptActivity.prototype[name] === 'function',
    ),
    projections: ['child', 'outcome', 'currentTask'].every((name) => {
        const descriptor = Object.getOwnPropertyDescriptor(ScriptActivity.prototype, name);
        return descriptor && typeof descriptor.get === 'function';
    }),
};
"#,
    );
    assert_eq!(
        run(&src, "__scriptActivitySurface"),
        serde_json::json!({ "constructor": "function", "methods": true, "projections": true }),
        "the exported ScriptActivity class exposes its lifecycle methods and read-only projections"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_constructor__contract() {
    let src = bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
const activity = new ScriptActivity(() => {});
globalThis.__activityConstructorFacts = {
    child: activity.child,
    outcome: activity.outcome,
    currentTask: activity.currentTask,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityConstructorFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({ "child": null, "outcome": null, "currentTask": null }),
        "constructing a run-fenced handle starts no child or worker"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_start__contract() {
    let src = async_bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
let created = 0;
let stopped = 0;
const logs = [];
const activity = new ScriptActivity((message) => logs.push(message));
const meta = {
    name: 'Worker',
    settingsSchema: { mode: { default: 'catalog' } },
    create: () => {
        created += 1;
        return new class extends LoopingBot {
            onStart() {
                globalThis.__startedMode = this.settings.str('mode');
                this.log(`ready ${this.settings.str('mode')}`);
            }
            onStop() { stopped += 1; }
        };
    },
};
await activity.start(meta, { mode: 'override' });
let secondStartError = null;
try {
    await activity.start(meta, {});
} catch (error) {
    secondStartError = error.message;
}
const started = {
    childPresent: activity.child !== null,
    mode: activity.child.settings.str('mode'),
    startedMode: globalThis.__startedMode,
    logs,
    created,
    secondStartError,
};
activity.stop();
globalThis.__activityStartFacts = {
    ...started,
    childAfterStop: activity.child,
    stopped,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityStartFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({
            "childPresent": true,
            "mode": "override",
            "startedMode": "override",
            "logs": ["[Worker] ready override"],
            "created": 1,
            "secondStartError": "An activity is already running",
            "childAfterStop": null,
            "stopped": 1,
        }),
        "start creates one child, applies caller overrides, retains its logger, and refuses a second child"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_loop__contract() {
    let src = async_bot(
        r#"
import { ScriptActivity } from '../../runtime/ScriptActivity.js';
import { BotHost } from '../../runtime/BotHost.js';
"#,
        r#"
globalThis.__rs2b0t_host.snapshot = { tick: 10 };
let loops = 0;
let stops = 0;
const activity = new ScriptActivity(() => {});
const meta = {
    name: 'Looper',
    settingsSchema: {},
    create: () => new class extends LoopingBot {
        loop() { loops += 1; }
        onStop() { stops += 1; }
    },
};
await activity.start(meta, {});
await activity.loop();
await activity.loop();
const loopCount = loops;
activity.stop();
globalThis.__activityLoopFacts = {
    loopCount,
    stopped: stops,
    child: activity.child,
    tick: BotHost.tickCount,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityLoopFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({ "loopCount": 1, "stopped": 1, "child": null, "tick": 10 }),
        "one eligible child turn advances its server-tick bound and prevents same-tick reentry"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_stop__contract() {
    let src = async_bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
let stopCount = 0;
const activity = new ScriptActivity(() => {});
await activity.start({
    name: 'StopOnce',
    settingsSchema: {},
    create: () => new class extends LoopingBot {
        onStop() { stopCount += 1; }
    },
}, {});
activity.stop();
activity.stop();
globalThis.__activityStopFacts = {
    stopCount,
    child: activity.child,
    outcome: activity.outcome,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityStopFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({ "stopCount": 1, "child": null, "outcome": null }),
        "stop cleans the owned child exactly once without stopping its parent"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_interrupt__contract() {
    let src = async_bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
let stopCount = 0;
const activity = new ScriptActivity(() => {});
await activity.start({
    name: 'Interruptible',
    settingsSchema: {},
    create: () => new class extends LoopingBot {
        onStop() { stopCount += 1; }
    },
}, {});
activity.interrupt('operator request');
globalThis.__activityInterruptFacts = {
    outcome: activity.outcome,
    child: activity.child,
    stopCount,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityInterruptFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({
            "outcome": { "kind": "interrupted", "reason": "operator request" },
            "child": null,
            "stopCount": 1,
        }),
        "interrupt publishes the exact child outcome and cleans only that child"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_outcome__contract() {
    let src = async_bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
const logs = [];
const activity = new ScriptActivity((message) => logs.push(message));
await activity.start({
    name: 'Failing',
    settingsSchema: {},
    create: () => new class extends LoopingBot {
        loop() { throw new Error('child failed'); }
    },
}, {});
await activity.loop();
globalThis.__activityOutcomeFacts = {
    outcome: activity.outcome,
    child: activity.child,
    logs,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityOutcomeFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({
            "outcome": { "kind": "failed", "reason": "child failed" },
            "child": null,
            "logs": ["failed: child failed"],
        }),
        "the actual child failure is retained with its reason and logged before cleanup"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_child__contract() {
    let src = async_bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
let created;
const activity = new ScriptActivity(() => {});
await activity.start({
    name: 'Identity',
    settingsSchema: {},
    create: () => (created = new class extends LoopingBot {}),
}, {});
const sameChild = activity.child === created;
activity.stop();
globalThis.__activityChildFacts = {
    sameChild,
    released: activity.child === null,
};
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityChildFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({ "sameChild": true, "released": true }),
        "child projects the exact factory object and releases its handle after cleanup"
    );
}

#[test]
#[expect(non_snake_case, reason = "the runtime census names this contract test")]
fn compat_v1_runtime__scriptactivity_currenttask__contract() {
    let src = async_bot(
        "import { ScriptActivity } from '../../runtime/ScriptActivity.js';",
        r#"
let entered;
const enteredTask = new Promise((resolve) => { entered = resolve; });
let releaseTask;
const activity = new ScriptActivity(() => {});
await activity.start({
    name: 'TaskRunner',
    settingsSchema: {},
    create: () => new class extends TaskBot {
        constructor() {
            super();
            this.loopDelay = 0;
            this.add({
                label: 'bank-item',
                validate: () => true,
                execute: () => {
                    entered();
                    return new Promise((resolve) => { releaseTask = resolve; });
                },
            });
        }
    },
}, {});
const loop = activity.loop();
await enteredTask;
const activeTask = activity.currentTask;
releaseTask();
await loop;
const idleTask = activity.currentTask;
activity.stop();
globalThis.__activityTaskFacts = { activeTask, idleTask };
"#,
    );
    assert_eq!(
        run_with_context(
            &src,
            "__activityTaskFacts",
            script_run_context(RuntimeRunState::Running, None),
        ),
        serde_json::json!({ "activeTask": "bank-item", "idleTask": null }),
        "currentTask reports the executing child task only during its actual execution"
    );
}

#[test]
fn client_cross_root_helpers_match_the_catalog_contract() {
    let src = bot(
        r#"
import { resolveWorldNumber } from '../../../client/config/worlds.js';
import Skill from '../../../client/shell/Skill.js';
"#,
        r#"
const params = values => ({
    getAll(key) {
        return key === 'world' ? values : [];
    },
});
const invalidWorld = values => {
    try {
        return resolveWorldNumber('w2.rs2b2t.com', params(values));
    } catch (error) {
        return String(error?.message ?? error);
    }
};
globalThis.__clientHelperFacts = {
    hosted: resolveWorldNumber('w2.rs2b2t.com:443', params([])),
    fallback: resolveWorldNumber('localhost:8081', params([])),
    explicit: resolveWorldNumber('w1.rs2b2t.com', params(['3'])),
    invalid: invalidWorld(['4']),
    duplicate: invalidWorld(['1', '2']),
    skillNames: Skill.names,
    skillUsed: Skill.used,
};
"#,
    );
    assert_eq!(
        run(&src, "globalThis.__clientHelperFacts"),
        serde_json::json!({
            "hosted": 2,
            "fallback": 1,
            "explicit": 3,
            "invalid": "world must be 1, 2 or 3",
            "duplicate": "world must be 1, 2 or 3",
            "skillNames": [
                "attack", "defence", "strength", "hitpoints", "ranged", "prayer", "magic",
                "cooking", "woodcutting", "fletching", "fishing", "firemaking", "crafting",
                "smithing", "mining", "herblore", "agility", "thieving", "slayer", "-unused-",
                "runecraft", "-unused-", "-unused-", "-unused-", "-unused-"
            ],
            "skillUsed": [
                true, true, true, true, true, true, true, true, true, true, true, true, true,
                true, true, true, true, true, false, false, true, false, false, false, false
            ],
        })
    );
}

#[test]
fn compat_v1_runtime_market_maker_missing_member_has_not_implemented_kind() {
    let src = bot(
        "import { MarketMaker } from '../../api/market/MarketMaker.js';",
        r#"
let missing;
try {
    MarketMaker.__compat_census_unknown;
} catch (error) {
    missing = { kind: error.kind, message: error.message };
}
globalThis.__missing = missing;
"#,
    );
    assert_eq!(
        run(&src, "globalThis.__missing"),
        serde_json::json!({
            "kind": "not-implemented",
            "message": "not impl: MarketMaker.__compat_census_unknown",
        })
    );
}

#[test]
fn compat_v1_runtime_execution_invalid_waits_have_not_implemented_kind() {
    let src = async_bot(
        "import { Execution } from '../../api/execution/Execution.js';",
        r#"
globalThis.__errors = [];
try {
    await Execution.delayUntil(null);
} catch (error) {
    globalThis.__errors.push({ kind: error.kind, message: error.message });
}
try {
    await Execution.delayUntilTicks(null, 1);
} catch (error) {
    globalThis.__errors.push({ kind: error.kind, message: error.message });
}
"#,
    );
    let iso = spawn(&src);
    iso.on_game_tick(1);
    let errors = iso
        .probe("globalThis.__errors")
        .expect("read Execution errors");
    iso.join();
    assert_eq!(
        errors,
        serde_json::json!([
            {
                "kind": "not-implemented",
                "message": "not impl: Execution.delayUntil: requires a function",
            },
            {
                "kind": "not-implemented",
                "message": "not impl: Execution.delayUntilTicks: requires a function",
            },
        ])
    );
}

/// Sort the `globalThis.__rs2b0t_*` names of one JavaScript source into those
/// the source assigns and those it only reads.
fn sort_host_globals<'a>(
    source: &'a str,
    read: &mut std::collections::BTreeSet<&'a str>,
    assigned: &mut std::collections::BTreeSet<&'a str>,
) {
    const GLOBAL: &str = "globalThis.";
    for (at, _) in source.match_indices("globalThis.__rs2b0t_") {
        let rest = &source[at + GLOBAL.len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        let after = after.trim_start();
        let assigns = after.starts_with("||=")
            || after.starts_with("??=")
            || (after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>"));
        if assigns {
            assigned.insert(name);
        } else {
            read.insert(name);
        }
    }
}

/// A shim module reaches Rust through host functions that the runtime
/// installs as globals. Every global that the prelude or an embedded shim
/// module reads and no shim assigns exists in a started isolate, so no shim
/// call can fail on a binding the runtime does not provide.
#[test]
fn every_host_global_a_shim_reads_is_installed() {
    let modules = script_js::shim::shim_modules();
    let mut read = std::collections::BTreeSet::new();
    let mut assigned = std::collections::BTreeSet::new();
    for source in modules
        .iter()
        .map(|module| module.contents())
        .chain([script_js::shim::PRELUDE])
    {
        sort_host_globals(source, &mut read, &mut assigned);
    }
    let host: Vec<&str> = read.difference(&assigned).copied().collect();
    assert!(
        host.contains(&"__rs2b0t_walk_api") && host.contains(&"__rs2b0t_now"),
        "the scan finds the host functions the shims call: {host:?}"
    );

    let iso = spawn("export default class T extends LoopingBot { loop() {} }");
    let names = serde_json::to_string(&host).expect("host global names are JSON");
    let missing = iso
        .probe(&format!(
            "{names}.filter((name) => typeof globalThis[name] === 'undefined')"
        ))
        .expect("read the installed host globals");
    iso.join();
    assert_eq!(
        missing,
        serde_json::json!([]),
        "shim modules read host globals the runtime does not install"
    );
}

/// A statement that allocates until the isolate's heap cap ends the script.
const FILL_THE_HEAP: &str =
    "{ const held = []; for (;;) held.push(new Array(100000).fill(held.length)); }";

/// The names of the `BroadcastChannel`s whose open requests the host holds.
fn opened_channels(iso: &LoadIsolate) -> Vec<String> {
    iso.drain_interacts()
        .into_iter()
        .filter_map(|req| match req {
            script::interact::InteractReq::ChannelOpen { name, .. } => Some(name),
            _ => None,
        })
        .collect()
}

/// Run tick `tick`, which takes the isolate to its V8 heap cap, and check
/// what the host sees of that tick. The cap is final: the run ended as
/// failed with the `js-memory` code and serves no later command. The tick
/// reported its stop and nothing else: it forwarded no batch, left no tick
/// error, and logged no cut (which would restart the script), no clean stop
/// and no `onStop` line.
fn assert_tick_ends_the_run_at_the_heap_cap(iso: &LoadIsolate, tick: u64) {
    let _ = iso.drain_logs();
    let _ = iso.take_interact_wire_for_test();
    iso.on_game_tick(tick);
    // Commands run in order: this one is refused once the isolate retired.
    iso.probe("true")
        .expect_err("a runtime at its heap cap serves no command");
    assert_eq!(
        iso.script_stop_receipt(),
        Some(script::surface::ScriptStopReceipt {
            tick,
            reason: "the script used more than 64 MiB of JavaScript heap".into(),
            failure: Some("js-memory"),
        })
    );
    assert!(iso.stopped(), "the isolate ended its run");
    assert_eq!(
        iso.take_interact_wire_for_test(),
        Vec::<Vec<u8>>::new(),
        "the capped tick forwards no batch"
    );
    assert_eq!(
        iso.pending_tick_error_count(),
        0,
        "the capped tick reports no tick error"
    );
    assert_eq!(
        iso.drain_logs(),
        [format!(
            "JavaScript heap limit reached on tick {tick}; isolate stopping"
        )],
        "the capped tick reports its stop and nothing else"
    );
}

/// A card whose `loop()` reaches the heap cap: the request the tick queued
/// before the cap is not forwarded, no frame listener runs afterwards, and
/// `onStop` does not run.
#[test]
fn the_heap_cap_ends_the_run_and_admits_no_more_script() {
    let src = format!(
        r#"
import {{ BotHost }} from '../../runtime/BotHost.js';
export default class T extends LoopingBot {{
    onStart() {{
        globalThis.__frames = 0;
        BotHost.addFrameListener(() => ++globalThis.__frames);
        new BroadcastChannel('before the cap');
    }}
    loop() {{
        if (!globalThis.__fill) return;
        new BroadcastChannel('at the cap');
        {FILL_THE_HEAP}
    }}
    onStop() {{ this.log('ON_STOP'); }}
}}
"#
    );
    let mut iso = spawn(&src);
    iso.on_game_tick(1);
    iso.probe("globalThis.__fill = true")
        .expect("the runtime serves commands below the cap");
    assert_eq!(
        opened_channels(&iso),
        ["before the cap"],
        "a tick below the cap forwards what it queued"
    );
    assert!(iso.test_client_frame(), "the frame listener is registered");
    assert_eq!(iso.probe("__frames").unwrap(), 1);

    assert_tick_ends_the_run_at_the_heap_cap(&iso, 2);
    assert!(
        !iso.test_client_frame(),
        "no frame listener runs after the cap"
    );
    assert_eq!(
        iso.join(),
        Vec::<String>::new(),
        "onStop does not run on a runtime at its heap cap"
    );
}

/// `onPaint` runs after the tick's queued requests are read. A tick whose
/// `onPaint` reaches the heap cap still forwards none of them.
#[test]
fn a_tick_capped_in_on_paint_forwards_nothing_it_queued() {
    let src = format!(
        r#"
export default class T extends LoopingBot {{
    loop() {{
        if (globalThis.__queue) new BroadcastChannel('queued in loop');
    }}
    onPaint() {{
        if (globalThis.__fill) {FILL_THE_HEAP}
    }}
}}
"#
    );
    let iso = spawn(&src);
    iso.on_game_tick(1);
    iso.probe("globalThis.__queue = true")
        .expect("the runtime serves commands below the cap");
    iso.on_game_tick(2);
    iso.probe("globalThis.__fill = true")
        .expect("the runtime serves commands below the cap");
    assert_eq!(
        opened_channels(&iso),
        ["queued in loop"],
        "below the cap, the tick forwards the request its loop queued"
    );

    assert_tick_ends_the_run_at_the_heap_cap(&iso, 3);
    iso.join();
}

/// `requestFinish` is a clean stop that `script.finish` listeners hear
/// first. A listener that reaches the heap cap fails the run instead: the
/// cap outranks the stop the script asked for, `onStop` does not run, and
/// the frame that tick painted before the listener ran is not published.
#[test]
fn a_finish_listener_at_the_heap_cap_fails_the_run_it_was_ending() {
    let src = format!(
        r#"
export default class T extends LoopingBot {{
    onStart() {{
        this.on('script.finish', () => {FILL_THE_HEAP});
    }}
    loop() {{
        if (globalThis.__finish) this.requestFinish('finished');
    }}
    onPaint(ctx) {{
        ctx.fillRect(globalThis.__finish ? 2 : 1, 0, 1, 1);
    }}
    onStop() {{ this.log('ON_STOP'); }}
}}
"#
    );
    let iso = spawn(&src);
    iso.on_game_tick(1);
    iso.probe("globalThis.__finish = true")
        .expect("the runtime serves commands below the cap");
    let painted_before = iso.paint().expect("tick 1 published its frame");
    assert!(
        !painted_before.canvas.is_empty(),
        "tick 1 painted its canvas"
    );

    assert_tick_ends_the_run_at_the_heap_cap(&iso, 2);
    assert_eq!(
        iso.paint(),
        Some(painted_before),
        "the capped tick publishes none of its paint"
    );
    assert_eq!(
        iso.join(),
        Vec::<String>::new(),
        "onStop does not run on a runtime at its heap cap"
    );
}

/// A host function reports a value it cannot read to the calling script as a
/// `TypeError`. What the script's own getter threw during the read goes on
/// unchanged.
#[test]
fn a_value_the_host_cannot_read_throws_in_the_calling_script() {
    let iso = spawn("export default class T extends LoopingBot { loop() {} }");
    iso.on_game_tick(1);
    let posted = iso
        .probe(
            r#"(() => {
    const channel = new BroadcastChannel('census');
    const post = (value) => {
        try {
            channel.postMessage(value);
            return 'posted';
        } catch (error) {
            return error.constructor.name;
        }
    };
    return [
        post({ ok: [1, 'two'] }),
        post(10n),
        post({ get mine() { throw new RangeError('mine'); } }),
    ];
})()"#,
        )
        .expect("read the three posts");
    iso.join();
    assert_eq!(
        posted,
        serde_json::json!(["posted", "TypeError", "RangeError"])
    );
}

/// Every rejection of a turn stays a candidate until the turn ends: one left
/// without a handler is reported however many before it gained one.
#[test]
fn an_unhandled_rejection_behind_many_handled_ones_is_reported() {
    let iso = spawn("export default class T extends LoopingBot { loop() {} }");
    iso.on_game_tick(1);
    let reject_200_handle = |handled: usize| {
        iso.probe(&format!(
            r#"(() => {{
    const all = [];
    for (let i = 0; i < 200; i++) all.push(Promise.reject(new Error('rejection ' + i)));
    for (let i = 0; i < {handled}; i++) all[i].catch(() => {{}});
    return all.length;
}})()"#
        ))
    };
    let all_handled = reject_200_handle(200);
    let last_unhandled = reject_200_handle(199);
    iso.join();
    assert_eq!(all_handled, Ok(serde_json::json!(200)));
    let error = last_unhandled.expect_err("the 200th rejection has no handler");
    assert!(error.contains("rejection 199"), "{error}");
}

/// An embedded module has one URL. The same path behind a host, or spelled
/// with an escape, names no module: it would otherwise load the source again
/// as a second module with its own state.
#[test]
fn only_its_canonical_url_names_an_embedded_module() {
    let src = r#"
import { BotHost } from '../../runtime/BotHost.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__imports) return;
        const imports = (globalThis.__imports = {});
        const here = import.meta.url.split('/');
        here.splice(-3);
        const canonical = here.join('/') + '/runtime/BotHost.js';
        const load = async (url) => {
            try {
                return (await import(url)).BotHost === BotHost ? 'same module' : 'second module';
            } catch (error) {
                return String(error.message).split(' "')[0];
            }
        };
        imports.canonical = await load(canonical);
        imports.host = await load(canonical.replace('file:///', 'file://elsewhere/'));
        imports.escaped = await load(canonical.replace('BotHost', '%42otHost'));
        imports.done = true;
    }
}
"#;
    let iso = spawn(src);
    iso.on_game_tick(1);
    let imports = iso.probe("__imports").expect("read the three imports");
    iso.join();
    assert_eq!(
        imports,
        serde_json::json!({
            "canonical": "same module",
            "host": "Module not found",
            "escaped": "Module not found",
            "done": true,
        })
    );
}
