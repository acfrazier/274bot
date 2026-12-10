use super::*;

/// Prepare a test spawn's raw origin through the common origin check. The
/// origin is JavaScript media; `expected` is the shape that the test asserts.
#[cfg(any(test, feature = "test-hooks"))]
pub(super) fn prepare_test_origin(
    origin: &str,
    expected: LoadShape,
    siblings: &[(String, String)],
) -> Result<(String, crate::library::prepare::CheckedLoad), LoadIsolateError> {
    let prepared = crate::library::prepare::prepare_raw_origin_for_test("bot.js", origin, siblings)
        .map_err(|refusal| LoadIsolateError::TestPreparation(refusal.to_string()))?;
    if prepared.checked.shape() != expected {
        return Err(LoadIsolateError::TestPreparation(format!(
            "origin prepared as {:?}, the test expects {expected:?}",
            prepared.checked.shape()
        )));
    }
    Ok((prepared.js, prepared.checked))
}

/// The per-run inputs one isolate is created from.
pub(crate) struct IsolateLoad {
    pub(crate) js: String,
    pub(crate) card_name: std::sync::Arc<str>,
    pub(crate) checked: crate::library::prepare::CheckedLoad,
    pub(crate) siblings: Vec<(String, String)>,
    pub(crate) game_data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
    pub(crate) named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
    pub(crate) wilderness_rules: std::sync::Arc<dyn script::surface::WildernessLevels>,
    pub(crate) execution: Option<api::identity::ExecutionId>,
    pub(crate) local_state: Option<std::sync::Arc<script::local_state::SlotState>>,
}

/// A test card prepared once and started any number of times: what a slot keeps of a card
/// between runs (`surface::JsStartCard`), with the content its runs select.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
#[derive(Clone)]
pub struct TestCard {
    js: Arc<str>,
    checked: crate::library::prepare::CheckedLoad,
    siblings: Arc<[(String, String)]>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    named_banks: Arc<api::named_banks::NamedBankFacts>,
}

#[cfg(any(test, feature = "test-hooks"))]
impl TestCard {
    /// Prepare raw origin through the common origin check. `shape` is the shape the test
    /// asserts.
    pub fn prepare(
        origin: &str,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
        game_data: Option<Arc<api::game_data::SelectedGameData>>,
        named_banks: Arc<api::named_banks::NamedBankFacts>,
    ) -> Result<Self, LoadIsolateError> {
        let (js, checked) = prepare_test_origin(origin, shape, &siblings)?;
        Ok(Self {
            js: js.into(),
            checked,
            siblings: siblings.into(),
            game_data,
            named_banks,
        })
    }

    /// The load of one run, as the slot's factory builds it from its start card.
    pub(in crate::runtime) fn load(&self) -> IsolateLoad {
        IsolateLoad {
            js: self.js.to_string(),
            card_name: "test card".into(),
            checked: self.checked,
            siblings: self.siblings.to_vec(),
            game_data: self.game_data.clone(),
            named_banks: Arc::clone(&self.named_banks),
            wilderness_rules: script::surface::no_wilderness(),
            execution: None,
            local_state: None,
        }
    }
}

/// The only production gameplay construction path is the slot-owned factory.
/// UI and control callers cannot create an isolate with this crate-private type.
#[derive(Default)]
pub(crate) struct GameplayFactory;

impl GameplayFactory {
    pub(crate) fn spawn_with_content_and_state(
        load: IsolateLoad,
        #[cfg(feature = "memory-profile")] profile_account: Option<std::sync::Arc<str>>,
    ) -> Result<LoadIsolate, LoadIsolateError> {
        LoadIsolate::spawn_inner(
            load,
            #[cfg(feature = "memory-profile")]
            profile_account,
        )
    }
}

impl LoadIsolate {
    /// Spawn a test isolate from raw origin through common preparation; returns once the thread is
    /// created, with V8 setup resolved by `poll_ready`. Platform or thread-create failure returns
    /// synchronously.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn spawn(
        origin: String,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
    ) -> Result<Self, LoadIsolateError> {
        let (js, checked) = prepare_test_origin(&origin, shape, &siblings)?;
        Self::spawn_inner(
            IsolateLoad {
                js,
                card_name: "test card".into(),
                checked,
                siblings,
                game_data: None,
                named_banks: std::sync::Arc::new(api::named_banks::NamedBankFacts::empty()),
                wilderness_rules: script::surface::no_wilderness(),
                execution: None,
                local_state: None,
            },
            #[cfg(feature = "memory-profile")]
            None,
        )
    }

    /// Spawn with selected wilderness rules for read-only contract tests.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn spawn_with_wilderness_rules(
        origin: String,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
        wilderness_rules: std::sync::Arc<dyn script::surface::WildernessLevels>,
    ) -> Result<Self, LoadIsolateError> {
        let (js, checked) = prepare_test_origin(&origin, shape, &siblings)?;
        Self::spawn_inner(
            IsolateLoad {
                js,
                card_name: "test card".into(),
                checked,
                siblings,
                game_data: None,
                named_banks: std::sync::Arc::new(api::named_banks::NamedBankFacts::empty()),
                wilderness_rules,
                execution: None,
                local_state: None,
            },
            #[cfg(feature = "memory-profile")]
            None,
        )
    }

    /// Spawn a test isolate that owns a native seat execution.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn spawn_with_execution(
        origin: String,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
        execution: api::identity::ExecutionId,
    ) -> Result<Self, LoadIsolateError> {
        let (js, checked) = prepare_test_origin(&origin, shape, &siblings)?;
        Self::spawn_inner(
            IsolateLoad {
                js,
                card_name: "test card".into(),
                checked,
                siblings,
                game_data: None,
                named_banks: std::sync::Arc::new(api::named_banks::NamedBankFacts::empty()),
                wilderness_rules: script::surface::no_wilderness(),
                execution: Some(execution),
                local_state: None,
            },
            #[cfg(feature = "memory-profile")]
            None,
        )
    }

    /// Spawn with immutable selected-revision facts. The Arc is shared
    /// until the isolate's one startup publication is complete.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn spawn_with_game_data(
        origin: String,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
        game_data: std::sync::Arc<api::game_data::SelectedGameData>,
    ) -> Result<Self, LoadIsolateError> {
        let (js, checked) = prepare_test_origin(&origin, shape, &siblings)?;
        Self::spawn_inner(
            IsolateLoad {
                js,
                card_name: "test card".into(),
                checked,
                siblings,
                game_data: Some(game_data),
                named_banks: std::sync::Arc::new(api::named_banks::NamedBankFacts::empty()),
                wilderness_rules: script::surface::no_wilderness(),
                execution: None,
                local_state: None,
            },
            #[cfg(feature = "memory-profile")]
            None,
        )
    }

    /// Spawn with selected-revision facts and named aliases.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn spawn_with_content(
        origin: String,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
        game_data: Option<std::sync::Arc<api::game_data::SelectedGameData>>,
        named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
    ) -> Result<Self, LoadIsolateError> {
        Self::spawn_test_card(&TestCard::prepare(
            &origin,
            shape,
            siblings,
            game_data,
            named_banks,
        )?)
    }

    /// Spawn one run of a prepared test card.
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub fn spawn_test_card(card: &TestCard) -> Result<Self, LoadIsolateError> {
        Self::spawn_inner(
            card.load(),
            #[cfg(feature = "memory-profile")]
            None,
        )
    }

    /// Spawn a test isolate with the same slot-owned local-state capability
    /// used by production runtime settings.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn spawn_with_local_state(
        origin: String,
        shape: LoadShape,
        siblings: Vec<(String, String)>,
        local_state: std::sync::Arc<script::local_state::SlotState>,
    ) -> Result<Self, LoadIsolateError> {
        let (js, checked) = prepare_test_origin(&origin, shape, &siblings)?;
        Self::spawn_inner(
            IsolateLoad {
                js,
                card_name: "test card".into(),
                checked,
                siblings,
                game_data: None,
                named_banks: std::sync::Arc::new(api::named_banks::NamedBankFacts::empty()),
                wilderness_rules: script::surface::no_wilderness(),
                execution: None,
                local_state: Some(local_state),
            },
            #[cfg(feature = "memory-profile")]
            None,
        )
    }

    /// Queue a whole refresh on the process ValidationSeat; the receiver owns the cards so the UI can
    /// fence the result.
    pub fn validate_prepared_batch(
        cards: Vec<crate::library::store::PreparedCard>,
        game_data: std::sync::Arc<api::game_data::SelectedGameData>,
        named_banks: std::sync::Arc<api::named_banks::NamedBankFacts>,
    ) -> Result<ValidationBatch, ValidationError> {
        validation::validate_batch(cards, game_data, named_banks)
    }

    pub(super) fn spawn_inner(
        load: IsolateLoad,
        #[cfg(feature = "memory-profile")] profile_account: Option<std::sync::Arc<str>>,
    ) -> Result<Self, LoadIsolateError> {
        super::super::platform::require_v8_platform()?;
        let supervisor = supervisor::get()?;
        let permit = supervisor.admit()?;
        let (tx, rx) = mpsc::channel::<IsolateCmd>();
        let (setup_tx, setup_rx) = mpsc::channel::<SetupMessage>();
        let (msg_tx, msg_rx) = mpsc::channel::<ThreadMsg>();
        #[cfg(feature = "memory-profile")]
        let shared = Shared::new(&load, profile_account);
        #[cfg(not(feature = "memory-profile"))]
        let shared = Shared::new(&load);
        let host = shared.host(rx, setup_tx, msg_tx);
        let handle = std::thread::Builder::new()
            .name("js-isolate".into())
            .stack_size(ISOLATE_STACK)
            .spawn(move || {
                let _permit = permit;
                isolate_main(load, host)
            })
            .map_err(LoadIsolateError::ThreadSpawn)?;
        Ok(shared.into_owner(tx, setup_rx, msg_rx, handle))
    }
}

/// Whether the card's code names a projection reader: such a card raises the demand before its
/// first tick, so its first read sees a built scene.
pub(super) fn projection_interest(load: &IsolateLoad) -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(names_projection_reader(
        &load.js,
        &load.siblings,
    )))
}

/// The state a `LoadIsolate` and its thread share, created before the thread starts.
struct Shared {
    #[cfg(feature = "memory-profile")]
    counters: std::sync::Arc<crate::runtime::memory_profile::Counters>,
    work_generation: Arc<std::sync::atomic::AtomicU64>,
    walking_ownership: Arc<crate::machine::WalkingOwnership>,
    compat_journal: Option<Arc<crate::compat::quest_journal::CompatJournalLease>>,
    paint_generation: Arc<std::sync::atomic::AtomicU64>,
    frame_interest: Arc<AtomicUsize>,
    loc_projection_interest: Arc<AtomicBool>,
    frame_ack_state: Arc<Mutex<FrameAckState>>,
    frame_ready: Arc<AtomicBool>,
    terminate: Arc<OnceLock<v8::IsolateHandle>>,
    logs: Arc<Mutex<Vec<String>>>,
    queued: Arc<AtomicUsize>,
    teardown: Arc<Mutex<Teardown>>,
    proof: TeardownProof,
    frame_ack_tx: mpsc::SyncSender<()>,
}

impl Shared {
    #[cfg(feature = "memory-profile")]
    fn new(load: &IsolateLoad, profile_account: Option<Arc<str>>) -> Self {
        let counters = crate::runtime::memory_profile::registered(profile_account);
        let mut shared = Self::without_counters(load);
        shared.counters = counters;
        shared
    }

    #[cfg(not(feature = "memory-profile"))]
    fn new(load: &IsolateLoad) -> Self {
        Self::without_counters(load)
    }

    fn without_counters(load: &IsolateLoad) -> Self {
        let (frame_ack_tx, frame_ack_rx) = mpsc::sync_channel(1);
        Self {
            #[cfg(feature = "memory-profile")]
            counters: crate::runtime::memory_profile::registered(None),
            work_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            walking_ownership: Arc::new(crate::machine::WalkingOwnership::default()),
            compat_journal: Some(Arc::new(
                crate::compat::quest_journal::CompatJournalLease::default(),
            )),
            paint_generation: Arc::new(std::sync::atomic::AtomicU64::new(
                NEXT_PAINT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            )),
            frame_interest: Arc::new(AtomicUsize::new(0)),
            loc_projection_interest: projection_interest(load),
            frame_ack_state: Arc::new(Mutex::new(FrameAckState {
                receiver: frame_ack_rx,
                pending: false,
                disconnected: false,
            })),
            frame_ready: Arc::new(AtomicBool::new(false)),
            terminate: Arc::new(OnceLock::new()),
            logs: Arc::new(Mutex::new(Vec::new())),
            queued: Arc::new(AtomicUsize::new(0)),
            teardown: Arc::new(Mutex::new(Teardown::new())),
            proof: TeardownProof::new(),
            frame_ack_tx,
        }
    }

    /// The owner's frame dispatch: the frame acknowledgements and their watchdog.
    fn frame_dispatch(&self) -> Arc<FrameDispatch> {
        Arc::new(FrameDispatch {
            state: Arc::clone(&self.frame_ack_state),
            watchdog: FrameWatchdog {
                teardown: Arc::clone(&self.teardown),
                terminate: Arc::clone(&self.terminate),
                logs: Arc::clone(&self.logs),
                ready: Arc::clone(&self.frame_ready),
            },
        })
    }

    /// The thread's end of the shared state; the channels are the caller's.
    fn host(
        &self,
        rx: Receiver<IsolateCmd>,
        setup: Sender<SetupMessage>,
        out: Sender<ThreadMsg>,
    ) -> IsolateHost {
        IsolateHost {
            cmds: CmdQueue {
                rx,
                queued: Arc::clone(&self.queued),
            },
            out,
            setup,
            work_generation: Arc::clone(&self.work_generation),
            walking_ownership: Arc::clone(&self.walking_ownership),
            compat_journal: self.compat_journal.clone(),
            paint_generation: Arc::clone(&self.paint_generation),
            teardown: Arc::clone(&self.teardown),
            frame_interest: Arc::clone(&self.frame_interest),
            frame_ready: Arc::clone(&self.frame_ready),
            loc_projection_interest: Arc::clone(&self.loc_projection_interest),
            frame_ack_tx: self.frame_ack_tx.clone(),
            terminate_cell: Arc::clone(&self.terminate),
            proof: self.proof.inner.clone(),
            #[cfg(feature = "memory-profile")]
            counters: Arc::clone(&self.counters),
        }
    }

    /// The owning `LoadIsolate`, once its thread has been spawned.
    fn into_owner(
        self,
        tx: Sender<IsolateCmd>,
        setup_rx: Receiver<SetupMessage>,
        msg_rx: Receiver<ThreadMsg>,
        handle: JoinHandle<()>,
    ) -> LoadIsolate {
        let frame_dispatch = self.frame_dispatch();
        LoadIsolate {
            #[cfg(feature = "memory-profile")]
            counters: self.counters,
            #[cfg(feature = "memory-profile")]
            last_completed: std::sync::atomic::AtomicU64::new(0),
            #[cfg(feature = "memory-profile")]
            dispatched: std::sync::atomic::AtomicU64::new(0),
            work_generation: self.work_generation,
            walking_ownership: self.walking_ownership,
            compat_journal: self.compat_journal,
            paint_generation: self.paint_generation,
            frame_interest: self.frame_interest,
            loc_projection_interest: self.loc_projection_interest,
            frame_ack_state: self.frame_ack_state,
            frame_dispatch,
            frame_ready: self.frame_ready,
            stopped: std::sync::atomic::AtomicBool::new(false),
            script_stop: Mutex::new(None),
            tx,
            queued: self.queued,
            snapshot_refused: AtomicBool::new(false),
            rx: Mutex::new(msg_rx),
            logs: self.logs,
            tick_errors: Mutex::default(),
            tick_outcomes: Mutex::default(),
            tick_outcome_error_generation: Mutex::new(None),
            script_cut: AtomicBool::new(false),
            interacts: Mutex::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            interact_wire: Mutex::default(),
            seat_batches: Mutex::default(),
            lifecycle: Mutex::default(),
            held_releases: Mutex::default(),
            holding_releases: AtomicBool::new(false),
            held_fence: Mutex::new(None),
            paint: Mutex::new(None),
            ignored_randoms: Mutex::default(),
            handle: Some(handle),
            terminate: self.terminate,
            setup: Mutex::new(SetupState::Pending {
                rx: setup_rx,
                deadline: Instant::now() + SETUP_TIMEOUT,
            }),
            in_flight: Mutex::new(None),
            teardown: self.teardown,
            proof: self.proof,
            #[cfg(feature = "test-hooks")]
            watchdog_suppressed: AtomicBool::new(false),
        }
    }
}
