use super::*;

pub(super) fn q4_accountleveler_probe_scenario() -> scenario::Scenario {
    let mut scenario = scenario::thiever_sustained_scenario();
    let seed_step = scenario
        .steps
        .iter()
        .position(|step| step.name == "seed stats, food, and tele to the guard stand")
        .expect("Thiever seed step");
    scenario.steps.truncate(seed_step);
    let bank_open = || scenario::Wait {
        arm: scenario::Proof::BankOpen,
        budget_ticks: 200,
    };
    scenario.name = "accountleveler_listener_probe";
    scenario.steps.extend([
        scenario::Step {
            name: "seed and open this account's full bank",
            kind: scenario::StepKind::Perform {
                send: Box::new(|client, _| {
                    cheat(client, "~bank_f2p");
                    cheat(client, "~bank");
                    true
                }),
            },
            wait: bank_open(),
        },
        scenario::Step {
            name: "start the AccountLeveler-listener probe on the full bank",
            kind: scenario::StepKind::StartScript,
            wait: bank_open(),
        },
        scenario::Step {
            name: "hold the full bank while the listener probe runs",
            kind: scenario::StepKind::Perform {
                send: Box::new(|_, _| true),
            },
            wait: bank_open(),
        },
    ]);
    scenario.proof = scenario::Proof::BankOpen;
    scenario.settings.start_script = Some("AccountLevelerListenerProbe");
    scenario.settings.script_settings_inject = None;
    scenario.settings.fixture_loadouts = None;
    scenario.settings.require_mainland_base = false;
    scenario.settings.terminal_shot = None;
    scenario
}

// The probe must import what AccountLeveler.ts imports: a compat-class card
// has no `Bank`, `BotHost`, `ScriptRunner` or `Game` globals.
pub(super) const Q4_ACCOUNTLEVELER_PROBE_SOURCE: &str = r##"import { Bank } from '../../api/bank/Bank.js';
import { Game } from '../../api/game/Game.js';
import { BotHost } from '../../runtime/BotHost.js';
import { ScriptRunner } from '../../runtime/ScriptRunner.js';

export default class AccountLevelerListenerProbe extends LoopingBot {
    override loopDelay = 100;

    private phase = 'train';
    private status = 'sampling';
    private detail = '';
    private lastLoggedAt = 0;
    private loopIterations = 0;
    private stopObserving: (() => void) | null = null;
    private readonly stock = {
        rows: 0,
        ready: false,
        observations: 0,
        observe(items: unknown[], ready: boolean): void {
            this.rows = items.length;
            this.ready = ready;
            this.observations = Math.min(this.observations + 1, 0xffff_ffff);
        },
    };
    private readonly session = {
        workSamples: 0,
        sampleWork(_at: number, _isWork: boolean): void {
            this.workSamples = Math.min(this.workSamples + 1, 0xffff_ffff);
        },
    };

    override async onStart(): Promise<void> {
        this.lastLoggedAt = Date.now();
        const items = Bank.items();
        const ready = Bank.ready();
        this.stock.observe(items, ready);
        super.log(`MEMAB_BANK_ROWS:${ready ? 1 : 0}:${items.length}`);
        this.stopObserving = BotHost.addFrameListener(() => {
            this.stock.observe(Bank.items(), Bank.ready());
            this.session.sampleWork(Date.now(), this.phase === 'train' && ScriptRunner.state === 'running' && !Bank.isOpen() && (Game.animating() || Game.inCombat()));
            if (ScriptRunner.state === 'running' && Date.now() - this.lastLoggedAt >= 30000) {
                const tile = Game.tile();
                this.log(`Still ${this.status}${this.detail ? `; ${this.detail}` : ''}; position ${tile ? `(${tile.x},${tile.z},${tile.level})` : 'unknown'}`);
            }
        });
    }

    override log(message: string): void {
        this.lastLoggedAt = Date.now();
        super.log(message);
    }

    override async loop(): Promise<void> {
        if (!Game.sceneReady()) return;
        this.loopIterations = (this.loopIterations + 1) % 1_000_000;
    }

    override onStop(): void {
        this.stopObserving?.();
        this.stopObserving = null;
    }
}"##;

pub(super) fn q4_accountleveler_probe_source(
    arm: Q4FrameArm,
    cell: Q4FrameCell,
) -> Result<String, String> {
    if cell.has_listener() != (arm == Q4FrameArm::Listener) {
        return Err("Q4 cell and listener arm do not match".into());
    }
    let (listener_start_at, listener_end_at) = locate_listener_block()?;
    let mut transformed = Q4_ACCOUNTLEVELER_PROBE_SOURCE.to_owned();
    match cell {
        Q4FrameCell::ZeroListeners => {
            transformed.replace_range(listener_start_at..listener_end_at, "");
        }
        Q4FrameCell::Removal => insert_removal_guard(&mut transformed, listener_start_at)?,
        Q4FrameCell::OneListener
        | Q4FrameCell::Pause
        | Q4FrameCell::Stop
        | Q4FrameCell::BusyFullBankSampling => {}
    }
    Ok(transformed)
}

/// The byte range of the one pinned `BotHost.addFrameListener` block in the
/// probe source, after checking it is the only registration and its body
/// keeps the pinned call order.
fn locate_listener_block() -> Result<(usize, usize), String> {
    let listener_start = "        this.stopObserving = BotHost.addFrameListener(() => {\n";
    let listener_matches = Q4_ACCOUNTLEVELER_PROBE_SOURCE
        .matches(listener_start)
        .count();
    if listener_matches != 1 {
        return Err(format!(
            "AccountLeveler-listener probe expected one registration, found {listener_matches}"
        ));
    }
    let registration_matches = Q4_ACCOUNTLEVELER_PROBE_SOURCE
        .matches("BotHost.addFrameListener(")
        .count();
    if registration_matches != 1 {
        return Err(format!(
            "AccountLeveler-listener probe expected one listener, found {registration_matches}"
        ));
    }
    let end_marker = "\n        });";
    let listener_start_at = Q4_ACCOUNTLEVELER_PROBE_SOURCE
        .find(listener_start)
        .expect("listener anchor count checked");
    let listener_end_at = Q4_ACCOUNTLEVELER_PROBE_SOURCE[listener_start_at..]
        .find(end_marker)
        .map(|offset| listener_start_at + offset + end_marker.len())
        .ok_or("AccountLeveler-listener probe block was incomplete")?;
    let listener_source = &Q4_ACCOUNTLEVELER_PROBE_SOURCE[listener_start_at..listener_end_at];
    if !listener_has_pinned_calls(listener_source) {
        return Err(
            "AccountLeveler-listener probe body does not match the pinned call order".into(),
        );
    }
    Ok((listener_start_at, listener_end_at))
}

/// Whether the listener body calls `Bank.items()` and `Bank.ready()` once
/// each, in the pinned order: stock observe, then sampleWork, then `Game.tile()`.
fn listener_has_pinned_calls(listener_source: &str) -> bool {
    listener_source.matches("Bank.items()").count() == 1
        && listener_source.matches("Bank.ready()").count() == 1
        && listener_source
            .find("this.stock.observe")
            .unwrap_or(usize::MAX)
            < listener_source
                .find("this.session.sampleWork")
                .unwrap_or(usize::MAX)
        && listener_source
            .find("this.session.sampleWork")
            .unwrap_or(usize::MAX)
            < listener_source.find("Game.tile()").unwrap_or(usize::MAX)
}

/// Make the probe's listener removable: stop it once the removal delay has
/// passed, checked before each stock observation.
fn insert_removal_guard(transformed: &mut String, listener_start_at: usize) -> Result<(), String> {
    let removal_after_ms = Q4_REMOVAL_DELAY.as_millis();
    let removal_at = format!("        const memabRemovalAt = Date.now() + {removal_after_ms};\n");
    transformed.insert_str(listener_start_at, &removal_at);
    let guard_anchor = "            this.stock.observe";
    let guard_at = transformed
        .find(guard_anchor)
        .ok_or("AccountLeveler-listener probe removal anchor was missing")?;
    transformed.insert_str(
        guard_at,
        concat!(
            "            if (Date.now() >= memabRemovalAt) {\n",
            "                this.stopObserving?.();\n",
            "                this.log(\"MEMAB_LISTENER_REMOVED\");\n",
            "                return;\n",
            "            }\n",
        ),
    );
    Ok(())
}
