use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModalRoots {
    AnyOpenRoot,
    PathRoots(Arc<[i32]>),
}

/// Permission to close observed main-interface roots.
///
/// Compatibility `Modals.close` uses every open root. A compiled Quester Path
/// carries only roots its selected operations can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalCloseCapability {
    roots: ModalRoots,
}

impl ModalCloseCapability {
    /// Permit the compatibility API to close any open main interface.
    pub fn any_open_root() -> Self {
        Self {
            roots: ModalRoots::AnyOpenRoot,
        }
    }

    /// Permit no main-interface close.
    pub fn none() -> Self {
        Self {
            roots: ModalRoots::PathRoots(Arc::from([])),
        }
    }

    /// Build the root set compiled from a Quester Path's operations.
    pub(crate) fn from_path_roots(roots: Vec<i32>) -> Self {
        Self {
            roots: ModalRoots::PathRoots(Arc::from(roots)),
        }
    }

    /// Whether this capability permits closing the observed root.
    pub fn allows(&self, root: i32) -> bool {
        if root == -1 {
            return false;
        }
        match &self.roots {
            ModalRoots::AnyOpenRoot => true,
            ModalRoots::PathRoots(roots) => roots.contains(&root),
        }
    }

    /// Whether the observed root is no longer the authorized close target.
    pub fn target_closed(&self, target_root: i32, observed_root: i32) -> bool {
        self.allows(target_root) && target_root != observed_root
    }

    /// Whether this capability contains no closeable roots.
    pub fn is_empty(&self) -> bool {
        matches!(&self.roots, ModalRoots::PathRoots(roots) if roots.is_empty())
    }
}

/// One interact request the shim `Bank`/`Banking` modules queue on the
/// host handle (`__rs2b0t_host.interact`); the isolate thread forwards the
/// queue to the host after each tick, and host-play dispatches each op
/// through the slot Driver. Missing targets fail closed at dispatch (no
/// matching loc/npc/item row → nothing is sent).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(tag = "op")]
pub enum InteractReq {
    /// Open the exact snapshot-selected loc. With no name/action the host
    /// validates `Use-quickly`; named access validates both without fallback.
    #[serde(rename = "open-booth")]
    OpenBooth {
        x: i32,
        z: i32,
        level: i32,
        id: i32,
        name: Option<String>,
        action: Option<String>,
    },
    /// Use a packed stand the player is adjacent to: a booth loc
    /// (Use-quickly) or a teller NPC (its 1-based op slot from the pack;
    /// `choose` is the dialog option the op's dialogue needs, deferred).
    #[serde(rename = "open-stand")]
    OpenStand {
        x: i32,
        z: i32,
        level: i32,
        kind: String,
        name: Option<String>,
        /// The stand's 1-based access op slot (booth Use-quickly or the
        /// teller NPC op from the pack).
        stand_op: Option<i32>,
        choose: Option<String>,
    },
    /// Packed nav (`Traveller` / `ScriptWalkArm`). Legacy travel bits default
    /// off. Prerequisite grants inherit unless a request explicitly forbids them.
    #[serde(rename = "walk")]
    Walk {
        x: i32,
        z: i32,
        level: i32,
        #[serde(default)]
        allow_teleports: bool,
        #[serde(default)]
        allow_wilderness: bool,
        #[serde(default)]
        allow_bank_fetch: bool,
        /// None inherits additive grants. Some(false) forbids dialogue repair.
        #[serde(default)]
        allow_prereq_dialogue: Option<bool>,
        /// None inherits additive grants. Some(false) forbids quest starts.
        #[serde(default)]
        allow_quest_start: Option<bool>,
        /// Isolate-allocated walk wait token. `0` on old callers.
        #[serde(default)]
        request_id: u64,
        /// Whether this route's follow may retain a measured door crossing.
        /// Only native `walkOpening` opts in.
        #[serde(default)]
        track_door_crossing: bool,
        /// Frozen rectangle and catalog avoid entries. Empty on old callers.
        #[serde(default)]
        avoid: Vec<InspectAvoidWire>,
        /// Per-walk named danger-zone exemptions. Empty on old callers.
        #[serde(default)]
        cross: Vec<String>,
    },
    /// Packed near-tile navigation; compat tile requests preserve the requested
    /// walkable tile as their route end while using radius only for arrival.
    #[serde(rename = "walk-near")]
    WalkNear {
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
        /// Compat tile walks route to the requested walkable tile; radius only governs arrival.
        #[serde(default)]
        compat_tile_intent: bool,
        #[serde(default)]
        allow_teleports: bool,
        #[serde(default)]
        allow_wilderness: bool,
        #[serde(default)]
        allow_bank_fetch: bool,
        /// None inherits additive grants. Some(false) forbids dialogue repair.
        #[serde(default)]
        allow_prereq_dialogue: Option<bool>,
        /// None inherits additive grants. Some(false) forbids quest starts.
        #[serde(default)]
        allow_quest_start: Option<bool>,
        /// Isolate-allocated walk wait token. `0` on old callers.
        #[serde(default)]
        request_id: u64,
        /// Whether this route's follow may retain a measured door crossing.
        /// Only native `walkOpening` opts in.
        #[serde(default)]
        track_door_crossing: bool,
        /// Frozen rectangle and catalog avoid entries. Empty on old callers.
        #[serde(default)]
        avoid: Vec<InspectAvoidWire>,
        /// Per-walk named danger-zone exemptions. Empty on old callers.
        #[serde(default)]
        cross: Vec<String>,
    },
    /// Select the nearest packed booth stand in Rust and route to that exact stand.
    #[serde(rename = "walk-nearest-bank")]
    WalkNearestBank,
    /// Stop the armed scripted walk follow (frozen: a `walkResilient` that
    /// returned has stopped its walker). A Rust machine sends it when its
    /// own walk wait timed out, before a later click the follow's next
    /// walk packet would otherwise cancel.
    /// `request_id` is the machine's own walk token: the host aborts only
    /// while that walk is the armed one, so a later script walk survives.
    #[serde(rename = "abort-walk")]
    AbortWalk {
        #[serde(default)]
        request_id: u64,
    },
    /// Pure inspect-route preview. `x/z/level` are the destination.
    #[serde(rename = "inspect-route")]
    InspectRoute {
        x: i32,
        z: i32,
        level: i32,
        from_x: i32,
        from_z: i32,
        from_level: i32,
        #[serde(default)]
        allow_teleports: bool,
        #[serde(default)]
        allow_wilderness: bool,
        #[serde(default)]
        allow_bank_fetch: bool,
        /// Frozen rectangle and catalog avoid entries.
        #[serde(default)]
        avoid: Vec<InspectAvoidWire>,
        /// Per-request named danger-zone exemptions.
        #[serde(default)]
        cross: Vec<String>,
        #[serde(default)]
        request_id: u64,
        /// Optional bounded expansion count for route inspection.
        #[serde(default)]
        max_expansions: Option<u64>,
    },
    /// Isolate-applied inspect consume-ack. Not a public JS request.
    /// Host rejects generation mismatch, seq 0, and seq above the posted ring.
    #[serde(rename = "inspect-ack")]
    InspectAck { seq: u64, generation: u64 },
    /// Scene/direct `try_move` packet with nearest fallback
    /// (`Interactions::walk_nearest`). World-scale `Traversal` uses the
    /// separate baked `Walk` / `WalkNear` requests.
    #[serde(rename = "walk-to")]
    WalkTo { x: i32, z: i32, level: i32 },
    /// Deposit-all the bank-side item named `name`. When `id` is present the
    /// host takes only the bank-side row with that exact item id and name and
    /// refuses rather than taking another row with the same name: a noted
    /// form is a different obj type (`certlink`) from its unnoted form, so the
    /// id keeps notes and edible food apart. Absent `id` keeps the first-name
    /// match.
    #[serde(rename = "deposit")]
    Deposit {
        name: String,
        #[serde(default)]
        id: Option<i32>,
    },
    /// Withdraw the bank item named `name` with the action label
    /// (`Withdraw All` / `Withdraw 10` / `Withdraw 1`).
    #[serde(rename = "withdraw")]
    Withdraw { name: String, action: String },
    /// Begin a host-owned, bounded Withdraw-X continuation. The host sends
    /// the X menu action now and only answers a later count dialog while the
    /// same bank session generation remains current.
    #[serde(rename = "withdraw-x")]
    WithdrawX {
        name: String,
        count: i32,
        bank_item_id: i32,
        lands_as_id: i32,
        action: String,
        bank_generation: u64,
    },
    /// Interact with a held inventory item by label. When `target_item_id` is
    /// present, `slot` is required and both are revalidated; a partial explicit
    /// id fails closed. Legacy requests without an id use name resolution and
    /// may constrain that lookup by `slot`.
    #[serde(rename = "held")]
    Held {
        name: String,
        action: String,
        #[serde(default)]
        slot: Option<i32>,
        #[serde(default)]
        target_item_id: Option<i32>,
    },
    /// Select one carried-item option by its 1-based `iop` index. R377's
    /// item type has five `iop` slots (engine/src/cache/config/ObjType.ts:149-150);
    /// its handler validates `iop[op - 1]` and triggers `OPHELD1 + (op - 1)`
    /// (engine/src/network/game/client/handler/OpHeldHandler.ts:45-48,65-68).
    #[serde(rename = "held-op", skip_deserializing)]
    HeldOp {
        item_id: i32,
        slot: i32,
        operation: i32,
    },

    /// Selected component-item operation (`Input.invButton`). Host
    /// dispatch re-resolves the exact current bank row by id/slot/
    /// component and sends `ActionSpec::Operation`. It does not answer
    /// the later count dialog.
    #[serde(rename = "inv-button")]
    InvButton {
        id: i32,
        slot: i32,
        component: i32,
        operation: i32,
        #[serde(default)]
        bank_generation: u64,
    },
    /// Click one piece on the open puzzle board (the widget `obj_ops`
    /// menu's held family, not the component `iop`). Host dispatch
    /// re-resolves the exact posted board row by id/slot/component under
    /// `generation` and sends the Held opcode (`Move`, else op 5): it
    /// never sends INV_BUTTON, and a sent packet is not board progress.
    #[serde(rename = "puzzle-move")]
    PuzzleMove {
        id: i32,
        slot: i32,
        component: i32,
        generation: u64,
    },
    /// Drag one bank row to `target_slot` (`INV_BUTTOND`). Host dispatch
    /// re-resolves the exact posted bank row by id/slot/component under
    /// `bank_generation`; `insert` is the client's mode byte, which the
    /// server ignores in favour of `%bankinsert` (`bank.rs2:6-11`).
    #[serde(rename = "bank-drag")]
    BankDrag {
        id: i32,
        slot: i32,
        component: i32,
        target_slot: i32,
        insert: bool,
        bank_generation: u64,
    },
    /// Close the open bank modal.
    #[serde(rename = "close")]
    Close,
    /// Interact with an NPC by name using an action label (`Pick`, …).
    #[serde(rename = "npc")]
    Npc {
        name: String,
        action: String,
        index: Option<i32>,
    },
    /// Interact with a loc at `(x, z, level)` using an action label.
    /// `id` is the selected loc type from the posted snapshot row. Host
    /// dispatch matches that identity on the current snapshot and refuses
    /// rather than taking another co-located row. Absent `id` keeps the
    /// previous first-row coordinate match.
    #[serde(rename = "loc")]
    Loc {
        x: i32,
        z: i32,
        level: i32,
        action: String,
        #[serde(default)]
        id: Option<i32>,
    },
    /// Interact with a ground item at `(x, z, level)` using an action label.
    /// A supplied `id` selects only that type at the exact tile and plane.
    /// Without it, dispatch retains the name/tile lookup for external callers.
    #[serde(rename = "obj")]
    Obj {
        x: i32,
        z: i32,
        level: i32,
        name: Option<String>,
        action: String,
        #[serde(default)]
        id: Option<i32>,
    },
    /// Interact with a player by name using an action label.
    #[serde(rename = "player")]
    Player { name: String, action: String },
    /// Use a held inventory item on a scene target (`Game.castOnItem`).
    #[serde(rename = "use-on")]
    UseOn {
        name: String,
        kind: String,
        target_name: Option<String>,
        x: i32,
        z: i32,
        level: i32,
        index: Option<i32>,
        source_item_id: Option<i32>,
        source_item_slot: Option<i32>,
        target_item_id: Option<i32>,
        target_item_slot: Option<i32>,
    },
    /// Use a widget (spell / interface button) on a scene target. For a pack
    /// (`held`), ground (`obj`) or loc target, `target_item_id` (and for a
    /// pack row its `target_item_slot`) name the exact row: host dispatch
    /// matches that identity and refuses rather than take another row with the
    /// same display name (several IDs share "Sapphire ring"). Absent ids keep
    /// the name match for external callers (`Game.castOnItem`).
    #[serde(rename = "use-widget-on")]
    UseWidgetOn {
        component_id: i32,
        kind: String,
        target_name: Option<String>,
        x: i32,
        z: i32,
        level: i32,
        index: Option<i32>,
        /// Expected scene-entity type for fail-closed native targets.
        #[serde(default)]
        target_id: Option<i32>,
        #[serde(default)]
        target_item_id: Option<i32>,
        #[serde(default)]
        target_item_slot: Option<i32>,
    },
    /// Continue the open chat dialog or an explicitly selected visible pause button.
    #[serde(rename = "continue")]
    ContinueDialog {
        #[serde(default)]
        component_id: Option<i32>,
    },
    /// Send a public message through the API's typed MESSAGE_PUBLIC builder
    /// (`api::prot::Send::message_public`, colour/effect 0) and normal Driver dispatch.
    #[serde(rename = "say-public")]
    SayPublic { text: String },
    /// Answer the chat modal's `option`-th choice (1-based).
    #[serde(rename = "answer")]
    Answer { option: i32 },
    /// Press an interface button by component id.
    #[serde(rename = "if-button")]
    IfButton { component_id: i32 },
    /// Accept the exact current duel page only after host-side revalidation
    /// of partner, empty stake containers and the expected rule mask.
    #[serde(rename = "duel-accept")]
    DuelAccept {
        screen: String,
        partner: String,
        rules: i32,
    },
    /// Press one fixed shop Buy/Sell op on the exact posted shop row. Rust
    /// owns the 10/5/1 batching, the packet-per-tick bound and the held-count
    /// settlement; the host selects the row by `id`/`slot`/`component` and
    /// never by the display `name` (two objs can share one).
    #[serde(rename = "shop-button")]
    ShopButton {
        kind: String,
        name: String,
        id: i32,
        slot: i32,
        component: i32,
        chunk: i32,
    },
    /// Press the exact posted anvil/main skill-multi row. Host dispatch
    /// re-resolves id/slot/component on the current main-make rows and
    /// sends `ActionSpec::Operation`. It does not fall back to a
    /// same-name row or answer a count dialog.
    #[serde(rename = "make-panel")]
    MakePanel {
        id: i32,
        slot: i32,
        component: i32,
        operation: i32,
    },
    /// Close the open main/side/chat modal (not the bank).
    #[serde(rename = "close-modal")]
    CloseModal,
    /// Answer the open count dialog with `value`.
    #[serde(rename = "answer-count")]
    AnswerCount { value: i32 },
    /// Switch the active side tab.
    #[serde(rename = "side-tab")]
    SideTab { tab: i32 },
    /// Wear/wield an inventory item. `id` selects the exact obj and `slot`
    /// the exact pack row when the caller knows them; a request that carries
    /// only `name` resolves to exactly one held obj and refuses a display
    /// name two held objs share.
    #[serde(rename = "wear")]
    Wear {
        name: String,
        #[serde(default)]
        id: Option<i32>,
        #[serde(default)]
        slot: Option<i32>,
    },
    /// Remove a worn item by resolved name (the worn component's `Remove`).
    #[serde(rename = "unequip")]
    Unequip { name: String },
    /// Toggle run on/off.
    #[serde(rename = "set-run")]
    SetRun { on: bool },
    /// Toggle auto-retaliate on/off.
    #[serde(rename = "set-retaliate")]
    SetRetaliate { on: bool },
    /// Toggle bank withdraw-as-note on/off.
    #[serde(rename = "set-note-mode")]
    SetNoteMode { on: bool },
    /// Host-side orbit yaw write (`client.orbit_camera_yaw`); no opcode.
    #[serde(rename = "set-camera-yaw")]
    SetCameraYaw { yaw: i32 },
    /// Native gather-family control; public JS interact rows cannot forge it.
    #[serde(rename = "gather-run", skip_deserializing)]
    GatherRun {
        request_id: u64,
        settings: std::sync::Arc<crate::native::SettingsBag>,
    },
    /// Native gather-family control; public JS interact rows cannot forge it.
    #[serde(rename = "gather-stop", skip_deserializing)]
    GatherStop { request_id: u64 },
    /// Native combat-session control; public JS interact rows cannot forge it.
    #[serde(rename = "combat-fight", skip_deserializing)]
    CombatFight {
        request_id: u64,
        request: std::sync::Arc<crate::api_combat::CombatSessionRequest>,
    },
    /// Native combat-session control; public JS interact rows cannot forge it.
    #[serde(rename = "combat-stop", skip_deserializing)]
    CombatStop { request_id: u64 },
    /// Reserved native progress-family control; public JS interact rows cannot forge it.
    #[serde(rename = "progress-read", skip_deserializing)]
    ProgressRead {
        request_id: u64,
        name: String,
        journal_only: bool,
    },
    /// Native cast-family control; public JS interact rows cannot forge it.
    #[serde(rename = "cast-npc", skip_deserializing)]
    CastNpc {
        request_id: u64,
        request: crate::combat::CastNpcRequest,
    },
    /// Native `RunManager.override` replacement. The V8 binding is the only
    /// producer; public JS interact rows cannot forge this host policy update.
    #[serde(rename = "run-policy", skip_deserializing)]
    RunPolicyOverride {
        policy: Option<api::run_policy::RunPolicyOverride>,
    },
    /// Execution.noteProgress: stamps both watchdog clocks. Not a game op.
    #[serde(rename = "note-progress")]
    NoteProgress,
    /// Compat runner: `loop()` promise fulfilled. Scheduler progress only.
    #[serde(rename = "loop-settled")]
    LoopSettled,
    /// Execution wait enqueue (parked rising edge). Scheduler progress.
    #[serde(rename = "wait-enqueued")]
    WaitEnqueued,
    /// Execution wait settle (including re-park in the same pump).
    #[serde(rename = "wait-settled")]
    WaitSettled,
    /// Validated `recoveryAnchor()` tile, isolate→host, generation-tagged.
    #[serde(rename = "recovery-anchor")]
    RecoveryAnchor { x: i32, z: i32, level: i32 },
    /// `recoveryAnchor()` missing, invalid, or threw.
    #[serde(rename = "recovery-anchor-none")]
    RecoveryAnchorNone,
    /// Open one isolate-local BroadcastChannel handle. The Play-owned broker
    /// authenticates the account and roster before admitting it.
    #[serde(rename = "channel-open")]
    ChannelOpen { channel_id: u64, name: String },
    /// Post one bounded structured-clone value. `data` is the native channel
    /// codec, carried as bytes in the existing FlatBuffer.
    #[serde(rename = "channel-post")]
    ChannelPost {
        channel_id: u64,
        name: String,
        data: Vec<u8>,
    },
    /// Close one isolate-local BroadcastChannel handle.
    #[serde(rename = "channel-close")]
    ChannelClose { channel_id: u64, name: String },
    /// Broker-to-isolate message. This variant never dispatches a game op.
    #[serde(rename = "channel-message")]
    ChannelMessage {
        channel_id: u64,
        sender: String,
        seq: u64,
        data: Vec<u8>,
    },
    /// Broker admission/lifecycle refusal delivered to the owning handle.
    #[serde(rename = "channel-status")]
    ChannelStatus { channel_id: u64, message: String },
    /// One canvas KeyboardEvent. `key` is the DOM key string; `code` is
    /// optional. `down` is keydown vs keyup. Host allowlists digits and
    /// Enter onto the slot Client's GameShell.
    #[serde(rename = "key")]
    Key {
        down: bool,
        key: String,
        #[serde(default)]
        code: String,
    },
    /// Bounded camera-key hold through the normal native input consumer.
    /// `identity` is stamped by the runtime, not supplied by a script.
    #[serde(rename = "key-gesture")]
    KeyGesture {
        key: String,
        duration_ms: u32,
        #[serde(default)]
        identity: u64,
    },
    /// One canvas MouseEvent. Coordinates stay f64 until native mapping.
    /// `identity` is the native permit at production; JS does not set it.
    #[serde(rename = "mouse")]
    Mouse {
        down: bool,
        #[serde(deserialize_with = "deserialize_js_f64")]
        x: f64,
        #[serde(deserialize_with = "deserialize_js_f64")]
        y: f64,
        #[serde(default, deserialize_with = "deserialize_js_button")]
        button: i32,
        #[serde(default)]
        identity: u64,
    },
}

impl InteractReq {
    pub fn is_automatic_walk(&self) -> bool {
        matches!(
            self,
            Self::Walk { .. } | Self::WalkNear { .. } | Self::WalkNearestBank | Self::WalkTo { .. }
        )
    }

    /// Foreground game work, as distinct from host-local, broker and lifecycle
    /// rows. Walks and canvas input still compete for foreground ownership.
    pub fn is_game(&self) -> bool {
        !matches!(
            self,
            Self::InspectRoute { .. }
                | Self::InspectAck { .. }
                | Self::SetCameraYaw { .. }
                | Self::ChannelOpen { .. }
                | Self::ChannelPost { .. }
                | Self::ChannelClose { .. }
                | Self::ChannelMessage { .. }
                | Self::ChannelStatus { .. }
                | Self::RunPolicyOverride { .. }
                | Self::GatherRun { .. }
                | Self::GatherStop { .. }
                | Self::CombatFight { .. }
                | Self::CombatStop { .. }
                | Self::ProgressRead { .. }
                | Self::CastNpc { .. }
                | Self::NoteProgress
                | Self::LoopSettled
                | Self::WaitEnqueued
                | Self::WaitSettled
                | Self::RecoveryAnchor { .. }
                | Self::RecoveryAnchorNone
        )
    }
}

/// One avoid entry of an inspect route or a walk. Catalog ids stay symbolic
/// until the host knows the arm-time endpoints and combat level.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(untagged)]
pub enum InspectAvoidWire {
    Rect {
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
        level: Option<i32>,
    },
    Catalog(String),
    Unsupported,
}

impl<'de> serde::Deserialize<'de> for InspectAvoidWire {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        if let Some(id) = value.as_str() {
            return Ok(Self::Catalog(id.to_string()));
        }
        let Some(obj) = value.as_object() else {
            return Ok(Self::Unsupported);
        };
        let coord = |camel: &str, snake: &str| {
            obj.get(camel)
                .or_else(|| obj.get(snake))
                .and_then(serde_json::Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
        };
        let (Some(min_x), Some(max_x), Some(min_z), Some(max_z)) = (
            coord("minX", "min_x"),
            coord("maxX", "max_x"),
            coord("minZ", "min_z"),
            coord("maxZ", "max_z"),
        ) else {
            return Ok(Self::Unsupported);
        };
        let level = coord("level", "level");
        Ok(Self::Rect {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        })
    }
}

fn deserialize_js_f64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = f64;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "a JS number")
        }
        fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<f64, E> {
            Ok(v)
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<f64, E> {
            Ok(v as f64)
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<f64, E> {
            Ok(v as f64)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<f64, E> {
            Ok(f64::NAN)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<f64, E> {
            Ok(f64::NAN)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<f64, E> {
            Ok(f64::NAN)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<f64, E> {
            Ok(f64::NAN)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<f64, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(f64::NAN)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<f64, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(f64::NAN)
        }
    }
    d.deserialize_any(V)
}

fn deserialize_js_button<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = i32;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "a JS button number")
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<i32, E> {
            Ok(i32::try_from(v).unwrap_or(i32::MIN))
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<i32, E> {
            Ok(i32::try_from(v).unwrap_or(i32::MIN))
        }
        fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<i32, E> {
            if v.is_finite() && v.fract() == 0.0 && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
                Ok(v as i32)
            } else {
                Ok(i32::MIN)
            }
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<i32, E> {
            Ok(i32::MIN)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<i32, E> {
            Ok(i32::MIN)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<i32, E> {
            Ok(i32::MIN)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<i32, E> {
            Ok(i32::MIN)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<i32, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(i32::MIN)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<i32, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(i32::MIN)
        }
    }
    d.deserialize_any(V)
}

impl InteractReq {
    /// Lifecycle facts for the native watchdog. Never dispatched as game ops.
    pub fn is_watchdog_lifecycle(&self) -> bool {
        matches!(
            self,
            Self::NoteProgress
                | Self::LoopSettled
                | Self::WaitEnqueued
                | Self::WaitSettled
                | Self::RecoveryAnchor { .. }
                | Self::RecoveryAnchorNone
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueuedInteract {
    /// Legacy gameplay or lifecycle request.
    pub req: InteractReq,
    /// Push-time walk outcome sequence shared by this physical batch.
    pub observed_walk_outcome_seq: u64,
}

impl std::borrow::Borrow<InteractReq> for QueuedInteract {
    fn borrow(&self) -> &InteractReq {
        &self.req
    }
}

#[cfg(test)]
mod prerequisite_wire_tests {
    use super::InteractReq;
    use crate::native::WalkBit;

    #[test]
    fn packed_walk_consent_defaults_to_inherit_and_preserves_false_as_forbid() {
        for op in ["walk", "walk-near"] {
            for value in [None, Some(false), Some(true)] {
                let mut request = serde_json::json!({
                    "op": op, "x": 3408, "z": 3489, "level": 0, "radius": 1
                });
                if let Some(value) = value {
                    request["allow_prereq_dialogue"] = value.into();
                    request["allow_quest_start"] = value.into();
                }
                let request: InteractReq = serde_json::from_value(request).expect("compat walk");
                let (dialogue, quest_start) = match request {
                    InteractReq::Walk {
                        allow_prereq_dialogue,
                        allow_quest_start,
                        ..
                    }
                    | InteractReq::WalkNear {
                        allow_prereq_dialogue,
                        allow_quest_start,
                        ..
                    } => (allow_prereq_dialogue, allow_quest_start),
                    _ => unreachable!("the selected wire operation is a packed walk"),
                };
                assert_eq!((dialogue, quest_start), (value, value));
                let expected = match value {
                    None => WalkBit::Inherit,
                    Some(false) => WalkBit::Forbid,
                    Some(true) => WalkBit::Allow,
                };
                assert_eq!(WalkBit::from(dialogue), expected);
                assert_eq!(WalkBit::from(quest_start), expected);
            }
        }
    }

    #[test]
    fn native_held_op_cannot_be_deserialized_from_public_json() {
        let request = serde_json::json!({
            "op": "held-op",
            "item_id": 590,
            "slot": 0,
            "operation": 2,
        });
        assert!(serde_json::from_value::<InteractReq>(request).is_err());
    }
}
