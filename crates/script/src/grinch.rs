//! Anchored collection policy over the shared ground, bank and walk machines.

use crate::acquire::{
    self, AcquireOutcome, AcquireRequest, AcquireVerdict, BankChoice, BankStage, CloseBank,
    CoinPolicy, DepositSpec, OpenGate, VendorChoice, WorldFacts,
};
use crate::gatherer::WorkArea;
use crate::ground_take::{FailureLedger, FailureStatus};
use crate::native::{
    ActionError, CompiledCard, ConfigError, Interrupt, NativePhase, NativeTick, PrepareContext,
    PreparedConfig, RetainedMemory, Script, ScriptFailure, ScriptFlow, ScriptStatus, SettingsApply,
    SettingsBag, StartError, StatusField, StatusValue, StopReason, WalkOptions, WalkRecovery,
    WalkRecoveryFailure, WalkRecoveryFrame, WalkRequest,
};
use crate::quester::families::reach::{choose_ground, Avoid, GroundIds, ReachArgs, ReachKind};
use crate::quester::prereq::reach::PrereqGroundTake;
use crate::quester::prereq::walk::PrereqWalk;
use crate::{CompiledId, SettingDef};
use api::ground_take::{GroundKey, GroundRefusal, TakeOutcome};
use api::selected::RunKey;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};
use std::task::Poll;

mod advance;
mod settings;
mod trace;

use settings::prepare;

const ITEMS: &[(i32, &str)] = &[
    (1961, "Easter egg (1961)"),
    (981, "Disk of returning (981)"),
    (1989, "Half full wine jug (1989)"),
    (1959, "Pumpkin (1959)"),
    (1053, "Green Halloween mask (1053)"),
    (1055, "Blue Halloween mask (1055)"),
    (1057, "Red Halloween mask (1057)"),
    (1050, "Santa hat (1050)"),
    (962, "Christmas cracker (962)"),
    (1038, "Red partyhat (1038)"),
    (1040, "Yellow partyhat (1040)"),
    (1042, "Blue partyhat (1042)"),
    (1044, "Green partyhat (1044)"),
    (1046, "Purple partyhat (1046)"),
    (1048, "White partyhat (1048)"),
    (1419, "Scythe (1419)"),
    (1037, "Bunny ears (1037)"),
    (4079, "Yo-yo (4079)"),
];

pub const CARD: CompiledCard = CompiledCard {
    id: CompiledId("Grinch"),
    native_kind: crate::native::request::NativeKind::Gather,
    name: "Grinch",
    description:
        "Collect selected visible holiday items around the Start tile, bank them and return.",
    category: "Gathering",
    schema_version: 1,
    reads_schema_versions: &[],

    schema,
    per_account_settings: &[],
    prepare,
    create,
    lifecycle: None,
};

/// Immutable choices prepared once for one settings revision.
pub struct Prepared {
    pub ids: Arc<[i32]>,
    pub radius: u16,
    /// `None` selects the nearest routable bank, never an air-distance fallback.
    pub bank: Option<Arc<str>>,
    pub banks: Arc<api::named_banks::NamedBankFacts>,
    pub selected: Arc<api::game_data::SelectedGameData>,
}

fn schema() -> &'static [SettingDef] {
    SCHEMA.as_slice()
}

static SCHEMA: LazyLock<Vec<SettingDef>> = LazyLock::new(|| {
    let mut items = setting("items", "string[]", None);
    items.label = Some("Items".into());
    items.options = ITEMS.iter().map(|(id, _)| id.to_string()).collect();
    items.option_labels = ITEMS.iter().map(|(_, label)| (*label).into()).collect();
    items.default =
        Some(serde_json::to_string(&items.options).expect("decimal item IDs serialize"));
    let mut radius = setting("radius", "number", Some("12"));
    radius.min = Some("1".into());
    radius.max = Some("16".into());
    radius.step = Some("1".into());
    let mut bank = setting("bank", "string", Some("Nearest"));
    bank.label = Some("Bank: Nearest reachable, or the bank you pick".into());
    bank.options.push("Nearest".into());
    bank.option_labels.push("Nearest reachable".into());
    bank.options_from = Some("named-banks".into());
    vec![
        items,
        radius,
        bank,
        setting("allow_wilderness", "boolean", Some("false")),
        setting("allow_danger_zones", "boolean", Some("false")),
        setting("allow_teleports", "boolean", Some("false")),
    ]
});

fn setting(id: &str, ty: &str, default: Option<&str>) -> SettingDef {
    SettingDef {
        id: id.into(),
        ty: ty.into(),
        default: default.map(str::to_string),
        label: None,
        min: None,
        max: None,
        step: None,
        options: Vec::new(),
        option_labels: Vec::new(),
        group: None,
        show_if: None,
        options_from: None,
        csv_toggle: None,
        help: None,
        item_option_spec: None,
    }
}

fn config_error(field: &str, code: &str, message: &str) -> StartError {
    StartError::Config(ConfigError::new(field, code, message))
}

fn create(
    run: RunKey,
    config: Arc<PreparedConfig>,
    _retained: &mut RetainedMemory,
) -> Result<Box<dyn Script>, StartError> {
    let prepared = config
        .get::<Arc<Prepared>>()
        .cloned()
        .ok_or_else(|| config_error("", "config-identity", "not a prepared Grinch card"))?;
    Ok(Box::new(Grinch {
        run,
        config,
        prepared,
        anchor: None,
        phase: Phase::AwaitReady,
        failures: FailureLedger::default(),
        excluded: 0,
        picked: 0,
        banked: 0,
        bank_required: false,
        return_recovery: None,
        paused: false,
        held: false,
        death: Default::default(),
        status_phase: NativePhase::Preparing,
        status: Arc::from("waiting for ready scene"),
        target: Arc::from(""),
        exclusions: Arc::from(""),
        dirty: true,
        debug_foreground: None,
        failure: None,
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Watch {
    ground_collision: (u64, u64, u64),
    inventory: Option<u64>,
    free_slots: i32,
    here: WorldTile,
    map_base: (i32, i32),
    reach_ready: bool,
}

impl Watch {
    fn observe(snapshot: SnapshotView<'_>) -> Option<Self> {
        let player = snapshot.local_player()?.value;
        snapshot.inventory()?;
        snapshot.ground_items()?;
        // Match native Walk's server-coordinate arrival, not render interpolation.
        let here = player.player.network;
        let world = snapshot.world()?.value;
        Some(Self {
            ground_collision: snapshot.ground_collision_generations()?,
            inventory: snapshot.inventory_packet_generation(),
            free_slots: snapshot.stock().free_slots()?,
            here,
            map_base: (world.map_base_x, world.map_base_z),
            reach_ready: crate::reach_rules::flood::live(
                snapshot.reach().map(|view| view.value),
                Some(player.player.network),
            )
            .is_some(),
        })
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "keep GroundTake inline to avoid a heap allocation on every pickup; Grinch measures 896 B per running bot"
)]
enum Phase {
    AwaitReady,
    Scan,
    Take {
        key: GroundKey,
        handle: PrereqGroundTake,
    },
    // Bank work is allocated only for the trip, not reserved in every empty wait.
    Bank(Box<acquire::run::AcquireRun>),
    Return(Option<PrereqWalk>),
    Idle(Watch, Option<u64>),
    Stopped,
}

struct Grinch {
    run: RunKey,
    config: Arc<PreparedConfig>,
    prepared: Arc<Prepared>,
    anchor: Option<WorldTile>,
    phase: Phase,
    failures: FailureLedger,
    excluded: u32,
    picked: u64,
    banked: u64,
    bank_required: bool,
    return_recovery: Option<Box<WalkRecovery>>,
    paused: bool,
    held: bool,
    death: crate::native::death::DeathLatch,
    status_phase: NativePhase,
    status: Arc<str>,
    target: Arc<str>,
    exclusions: Arc<str>,
    dirty: bool,
    debug_foreground: Option<bool>,
    failure: Option<ScriptFailure>,
}

impl Grinch {
    fn set_status(&mut self, phase: NativePhase, status: &str) {
        if self.status_phase != phase || self.status.as_ref() != status {
            self.status_phase = phase;
            self.status = Arc::from(status);
            self.dirty = true;
        }
    }

    fn clear_target(&mut self) {
        if !self.target.is_empty() {
            self.target = Arc::from("");
            self.dirty = true;
        }
    }

    fn invalidate(&mut self) {
        // Wrappers revoke their current native handle before this owner is reused.
        self.cancel_wrapped_actions();
        self.phase = Phase::AwaitReady;
        self.clear_target();
        self.set_status(NativePhase::Preparing, "waiting for ready scene");
    }
    fn cancel_wrapped_actions(&mut self) {
        match &mut self.phase {
            Phase::Take { handle, .. } => handle.cancel(),
            Phase::Return(Some(walk)) => {
                walk.cancel();
                if let Some(recovery) = self.return_recovery.as_mut() {
                    recovery.suspend_follow();
                }
            }
            _ => {}
        }
    }

    fn publish(&mut self, tick: &mut NativeTick<'_>) {
        if api::hostlog::debug_enabled() {
            let foreground = tick
                .cx
                .ledger
                .as_ref()
                .and_then(|ledger| ledger.owner.as_ref())
                .is_some_and(|owner| owner.live());
            if self.dirty || self.debug_foreground != Some(foreground) {
                self.trace_state(tick, foreground);
                self.debug_foreground = Some(foreground);
            }
        }
        if !self.dirty {
            return;
        }
        tick.output.status(ScriptStatus {
            run: self.run,
            card: CARD.id,
            phase: self.status_phase,
            active_settings: self.config.revision(),
            pending_settings: None,
            fields: Arc::from([
                StatusField {
                    key: "status",
                    label: "Status",
                    value: StatusValue::Text(Arc::clone(&self.status)),
                },
                StatusField {
                    key: "picked",
                    label: "Picked up",
                    value: StatusValue::Integer(i64::try_from(self.picked).unwrap_or(i64::MAX)),
                },
                StatusField {
                    key: "banked",
                    label: "Banked",
                    value: StatusValue::Integer(i64::try_from(self.banked).unwrap_or(i64::MAX)),
                },
                StatusField {
                    key: "target",
                    label: "Target",
                    value: StatusValue::Text(Arc::clone(&self.target)),
                },
                StatusField {
                    key: "excluded",
                    label: "Run exclusions",
                    value: StatusValue::Text(Arc::clone(&self.exclusions)),
                },
            ]),
            survival: crate::survival::SurvivalReport::default(),
            failure: self.failure.clone(),
        });
        self.dirty = false;
    }

    fn fail(&mut self, code: &str, message: impl Into<Arc<str>>) -> ScriptFailure {
        let failure = ScriptFailure {
            code: Arc::from(code),
            message: message.into(),
        };
        self.cancel_wrapped_actions();
        self.phase = Phase::Stopped;
        self.clear_target();
        self.set_status(NativePhase::Blocked, &failure.message);
        self.failure = Some(failure.clone());
        self.dirty = true;
        failure
    }

    fn action_failure(&mut self, error: ActionError) -> ScriptFailure {
        self.fail("action-failed", format!("native action failed: {error:?}"))
    }

    fn selected_held(&self, snapshot: SnapshotView<'_>) -> i64 {
        let stock = snapshot.stock();
        self.prepared
            .ids
            .iter()
            .map(|id| i64::from(stock.held(*id).unwrap_or(0).max(0)))
            .sum()
    }

    fn start_bank(&mut self, tick: &mut NativeTick<'_>) -> Result<(), ScriptFailure> {
        if !self.bank_required && self.selected_held(tick.cx.snapshot()) == 0 {
            return Err(self.fail(
                "inventory-blocked",
                "inventory is full and contains no selected item to deposit",
            ));
        }
        self.bank_required = true;
        self.return_recovery.get_or_insert_with(Box::default);
        self.clear_target();
        let request = AcquireRequest {
            needs: Arc::from([]),
            deposit: Some(DepositSpec::Ids {
                products: Arc::clone(&self.prepared.ids),
                keep: Arc::from([]),
            }),
            bank: BankChoice {
                bank: None,
                explicit: self.prepared.bank.clone(),
                required: self.prepared.bank.is_some(),
            },
            stage: BankStage::Planned,
            partial_ok: false,
            close: CloseBank::Close,
            vendor: VendorChoice::None,
            coins: CoinPolicy::None,
            walk: WalkOptions::default(),
            required_after: tick.cx.evidence(),
        };
        let world = WorldFacts {
            data: Some(&self.prepared.selected),
            members: tick
                .cx
                .snapshot()
                .world()
                .is_some_and(|world| world.value.members),
        };
        let plan = acquire::plan::plan(&request, &tick.cx.snapshot().stock(), world)
            .map_err(|error| self.action_failure(error))?;
        let AcquireVerdict::Plan(plan) = plan else {
            return Err(self.fail(
                "bank-incomplete",
                "selected-only deposit did not produce a bank plan",
            ));
        };
        self.phase = Phase::Bank(Box::new(acquire::run::AcquireRun::new(
            request,
            plan,
            &self.prepared.banks,
            &tick.cx,
        )));
        self.set_status(NativePhase::Working, "banking selected items");
        Ok(())
    }

    fn exclude_id(&mut self, id: i32, tick: &mut NativeTick<'_>) {
        let Some(index) = self
            .prepared
            .ids
            .iter()
            .position(|selected| *selected == id)
        else {
            return;
        };
        let bit = 1_u32 << index;
        if self.excluded & bit != 0 {
            return;
        }
        self.excluded |= bit;
        let text = format!(
            "excluded {}: already owned, until next Start",
            item_label(id)
        );
        tick.output.log(api::hostlog::Level::Info, &text);
        self.append_exclusion(&text);
    }

    fn append_exclusion(&mut self, text: &str) {
        self.exclusions = if self.exclusions.is_empty() {
            Arc::from(text)
        } else {
            Arc::from(format!("{}; {text}", self.exclusions))
        };
        self.dirty = true;
    }

    fn scan(&mut self, tick: &mut NativeTick<'_>, watch: Watch) -> Result<(), ScriptFailure> {
        if self.bank_required || watch.free_slots == 0 {
            return self.start_bank(tick);
        }
        if self.return_recovery.is_some() {
            self.phase = Phase::Return(None);
            self.set_status(NativePhase::Working, "returning to start");
            return Ok(());
        }
        let anchor = self.anchor.expect("scan follows ready anchor capture");
        let selected = choose_ground(
            &tick.cx,
            GroundIds::Selected {
                ids: &self.prepared.ids,
                excluded: self.excluded,
                failures: Some(&self.failures),
            },
            None,
            WorkArea::at_start(anchor, self.prepared.radius),
            &Avoid::default(),
        )
        .reachable()
        .map(|choice| {
            (
                GroundKey {
                    id: choice.def.id,
                    tile: choice.tile,
                },
                Arc::<str>::from(
                    choice
                        .def
                        .name
                        .as_deref()
                        .unwrap_or(item_label(choice.def.id)),
                ),
            )
        });
        if let Some((key, name)) = selected {
            if !tick.cx.may_continue_this_tick() {
                return Ok(());
            }
            let args = ReachArgs {
                kind: ReachKind::Ground {
                    id: key.id,
                    obj: name,
                },
                op: Arc::from("Take"),
                anchor: Some(anchor),
                radius: i32::from(self.prepared.radius),
                wait_if_missing: false,
                target_tile: Some(key.tile),
                reachable_only: true,
                approach: Default::default(),
            };
            let handle = match PrereqGroundTake::begin(args, tick.actions, &mut tick.cx) {
                Ok(handle) => handle,
                Err(ActionError::BudgetExhausted) => return Ok(()),
                Err(error) => return Err(self.action_failure(error)),
            };
            self.target = Arc::from(item_label(key.id));
            self.dirty = true;
            self.phase = Phase::Take { key, handle };
            self.set_status(
                NativePhase::Working,
                &format!("collecting {}", item_label(key.id)),
            );
        } else if watch.here != anchor {
            self.return_recovery = Some(Box::default());
            self.phase = Phase::Return(None);
            self.set_status(NativePhase::Working, "returning to start");
        } else {
            self.clear_target();
            self.phase = Phase::Idle(watch, self.failures.next_expiry(tick.cx.evidence().tick));
            self.set_status(
                NativePhase::Waiting,
                &format!("waiting for items, r={}", self.prepared.radius),
            );
        }
        Ok(())
    }
}

impl Script for Grinch {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if matches!(self.phase, Phase::Stopped) {
            return self.failure.clone().map_or(Ok(ScriptFlow::Complete), Err);
        }
        self.adopt_run(tick)?;
        if self.paused || self.held || !tick.cx.eligible {
            return self.idle_tick(tick);
        }
        if self.death.observe(tick.cx.snapshot()) {
            let failure = self.fail(
                "death",
                "Grinch stops on death; Start again to capture a new anchor",
            );
            self.publish(tick);
            return Err(failure);
        }
        let Some(watch) = Watch::observe(tick.cx.snapshot()) else {
            return self.idle_tick(tick);
        };
        if self.anchor.is_none() {
            self.anchor = Some(watch.here);
        }
        if self.modal_blocks_scan(tick) {
            return self.idle_tick(tick);
        }
        let result = self.drive(tick, watch);
        self.publish(tick);
        result.map(|()| ScriptFlow::Continue)
    }

    fn configure(&mut self, next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        if next.card() != CARD.id || next.get::<Arc<Prepared>>().is_none() {
            return Err(ConfigError::new(
                "",
                "config-identity",
                "not a prepared Grinch card",
            ));
        }
        Ok(SettingsApply::RestartRequired)
    }

    fn interrupt(&mut self, event: Interrupt) {
        match event {
            Interrupt::Pause => self.paused = true,
            Interrupt::Resume => self.paused = false,
            Interrupt::Hold(held) => self.held = held,
            Interrupt::SessionEnded | Interrupt::SessionReady => {}
        }
        if !matches!(self.phase, Phase::Stopped) {
            self.invalidate();
        }
    }

    fn on_stop(&mut self, _reason: StopReason) {
        self.cancel_wrapped_actions();
        self.phase = Phase::Stopped;
        self.clear_target();
    }

    fn waits_for_evidence(&self) -> bool {
        matches!(self.phase, Phase::Idle(..))
    }

    fn recovery_anchor(&self) -> Option<WorldTile> {
        (!matches!(
            self.phase,
            Phase::Take { .. } | Phase::Bank(_) | Phase::Return(Some(_)) | Phase::Stopped
        ))
        .then_some(self.anchor)
        .flatten()
    }
}

fn item_label(id: i32) -> &'static str {
    ITEMS
        .iter()
        .find(|(known, _)| *known == id)
        .map_or("Selected item", |(_, label)| *label)
}
