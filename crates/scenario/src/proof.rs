//! Proof predicates: named assertions over a `GameSnapshot`. A step's
//! evidence arm and a scenario's terminal proof are the same type, so the
//! JSON evidence can name exactly which predicate passed or failed.

use api::obj_names::ObjNames;
use api::snapshot::{
    ActorKind, ChatLineView, GameSnapshot, GroundItemView, LocView, MenuOperation,
    MenuTargetSelector, WidgetRoot, WidgetView, WorldTile,
};
use nav_planner::arrival::arrived;
use nav_planner::tile::{chebyshev, Tile};

/// Caller-supplied evidence that a base varp was received in this session.
/// The caller owns provenance and required freshness, such as a receipt after
/// an action starts. The runner only matches the index and current base value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedVarpWitness {
    /// The base-varp index named by the selected varbit definition.
    pub varp_id: i32,
    /// The base-varp value independently observed in the current session.
    pub value: i32,
}

/// A named predicate over observable game state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    /// `has_item("Bones")`: inventory holds `count` of the obj named
    /// `name`, resolved through the runner's shared obj table.
    Item { name: &'static str, count: i32 },
    /// `has_item(name) <= count`: the inv holds at most `count` of the
    /// obj named `name` — the consume-side arm (a BoneBurier run has
    /// buried the difference from the seeded count).
    ItemAtMost { name: &'static str, count: i32 },
    /// Inventory contains at least `count` of exact object `id`.
    ItemId { id: i32, count: i32 },
    /// Inventory contains at most `count` of exact object `id`.
    ItemIdAtMost { id: i32, count: i32 },
    /// Inventory count of exact object `id` increased by at least `count`
    /// from the runner-captured inventory baseline. Bare checks fail closed.
    ProductDelta { id: i32, count: i32 },
    /// Inventory count of exact object `id` decreased by at least `count`
    /// from the runner-captured inventory baseline. Bare checks fail closed.
    InputConsumed { id: i32, count: i32 },
    /// Inventory contains at least `count` of any exact object in `ids`.
    ItemIdAny { ids: &'static [i32], count: i32 },
    /// Every posted inventory slot is occupied (the pack is full: occupied
    /// entries reach the snapshot's posted `inventory_size`) and the pack
    /// holds at least `count` of exact object `id`. For fill-to-full
    /// gatherers, where a natural random-event item may take a slot the
    /// product would otherwise hold: an exact full-pack-of-product arm
    /// would gate on that chance outcome, while this arm still requires
    /// the full pack the script's own bank trip triggers on. Fails closed
    /// while no inventory size is posted.
    ItemIdInFullPack { id: i32, count: i32 },
    /// Seeded clue `seeded` has left the pack, and a different clue scroll
    /// or a casket is held. Name-resolved so a random next-step scroll still
    /// counts; the seed id cannot satisfy this while it remains. Fail-closed
    /// without obj names and unless `ingame && scene_state == 2`.
    ClueReplaced { seeded: i32 },
    /// Host-fed Sherlock guardian oracle: Protect from Magic acknowledgement,
    /// at most one bounded in-flight hit, held protect until the kill, prayers
    /// off within three game ticks of the kill, and the seeded clue replaced by a
    /// casket. Snapshot-only checks fail closed.
    ClueProtectWindow { seeded: i32 },

    /// An exact object `id` is present in a worn-equipment slot.
    EquipmentId { id: i32 },
    /// A fresh, open bank contains at least `count` of the named item.
    BankItem { name: &'static str, count: i32 },
    /// A fresh, open bank contains at most `count` of the named item.
    BankItemAtMost { name: &'static str, count: i32 },
    /// A fresh, open bank contains at least `count` of exact object `id`.
    BankItemId { id: i32, count: i32 },
    /// A fresh, open bank contains at least `count` of *any* exact object in
    /// `ids` — for a class of RNG-fed drops where no single id is guaranteed
    /// but at least one has to land (the AutoFighter bank cell's six
    /// Guard-reachable loot ids).
    BankItemIdAny { ids: &'static [i32], count: i32 },
    /// A fresh, open bank contains at most `count` of exact object `id`.
    BankItemIdAtMost { id: i32, count: i32 },
    /// The bank modal is closed after a preceding observed bank step.
    BankClosed,
    /// A Make-X count prompt is currently open.
    AmountPrompt,
    /// The admitted native gesture was released after its duration and changed
    /// the observed orbit camera. Bare snapshot checks fail closed.
    CameraDelta,
    /// The bank window is open and its contents have loaded (`fresh_bank`).
    BankOpen,
    /// `arrived(x, z, level)`: standing on the tile (or adjacent to it
    /// when the dest is solid).
    Arrived { x: i32, z: i32, level: i32 },
    /// `arrived_near(x, z, level, r)`: standing within chebyshev `r` of
    /// the tile on the level — for hops whose landing is randomised (the
    /// essence-mine exit portal teleports within a radius of the wizard's
    /// anchor).
    ArrivedNear {
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    /// Latched per step by the runner: the player stood on the level inside
    /// the inclusive rectangle at any observed dirty snapshot of the current step. For
    /// a walk whose route passes a landing or lever tile without stopping
    /// there, where [`Proof::ArrivedNear`] would only see the final tile. A
    /// Chebyshev radius `r` around a tile is the box `[x-r, x+r]×[z-r, z+r]`.
    /// Fails closed on a bare snapshot.
    VisitedWithin {
        min_x: i32,
        max_x: i32,
        min_z: i32,
        max_z: i32,
        level: i32,
    },
    /// A structured operation/target is present in the current menu while an
    /// `ObserveMenu` step is armed. Snapshot-only checks fail closed.
    /// A step wait arm requires that same step to be `ObserveMenu`.
    /// A terminal proof requires the last step to be `ObserveMenu`. Otherwise it
    /// stays false until the deadline or an earlier failure, such as a failed script.
    MenuHasEntry {
        operation: MenuOperation,
        target: MenuTargetSelector,
    },
    /// The selected actor has active overhead text with these native style codes.
    /// Requires a matching `ObserveActor`; a bare snapshot check fails closed.
    ActorChatStyle {
        actor: api::snapshot::ActorSelector,
        colour: i32,
        effect: i32,
    },
    /// The selected actor currently displays this exact overhead text.
    /// Requires a matching `ObserveActor`, not a chat-ring message.
    OverheadText {
        actor: api::snapshot::ActorSelector,
        text: &'static str,
    },
    /// Continuous observation saw this text with positive remaining cycles,
    /// a decreasing timer, and then no text with timer zero on the same actor
    /// and session. Disappearance, replacement, and session changes do not pass.
    OverheadTextLifetime {
        actor: api::snapshot::ActorSelector,
        text: &'static str,
    },
    /// `arrived_ring(x, z, level, min..=max)`: on the level, Chebyshev
    /// `min..=max` from the tile — where a File card's own walk from a
    /// known Start tile ends when it picks a destination by distance.
    ArrivedRing {
        x: i32,
        z: i32,
        level: i32,
        min: i32,
        max: i32,
    },
    /// `script_receipt(prefix)`: the running File card painted a receipt
    /// row starting with `prefix` after StartScript — the outcome of a card
    /// that only observes. Host-fed: the live pump hands the runner the
    /// driven slot's published paint
    /// ([`crate::ScenarioRunner::observe_script_paint`]), so a bare
    /// snapshot check fails closed.
    ScriptReceipt { prefix: &'static str },
    /// `script_running`: the compiled Start reached `RunState::Running`.
    /// Host-fed via [`crate::ScenarioRunner::observe_script_running`]; a
    /// bare snapshot check fails closed. Rejection fails the step with
    /// the Start reason instead of waiting out this arm.
    ScriptRunning,
    /// The host observes an Idle script slot with no native run after Stop.
    /// Snapshot-only checks fail closed.
    ScriptIdle,
    /// `in_essence_mine`: standing inside the Rune Essence mine enclosure
    /// (m45_75) — the entry teleport lands at a random
    /// `essence_mine_teleports` coord, never the pad exactly.
    EssenceMine,
    /// `chat_choice`: a chat modal with at least one choice button is
    /// open (a `p_choiceN` dialog waiting for an answer).
    ChatChoice,
    /// `quest_done("Rune Mysteries Quest")`: the quest tab paints the
    /// quest's row green — the same journal read the nav
    /// [`nav_planner::WorldState`] gates quest edges on.
    QuestDone { name: &'static str },
    /// Tutorial overlay is closed (`tut_com_id == -1`).
    TutorialClosed,
    /// Chat modal is closed (`modals.chat == -1`) — DrainDialogs after
    /// `advancestat` waits here once the level-up IF is gone.
    ChatClosed,
    /// A native continuation is active: the published continue id, chat
    /// modal root, or an open-root `BUTTON_CONTINUE` is present.
    ActiveContinue,
    /// No active chat continue: the published continue id is absent, the
    /// chat modal root is closed, and no open-root widget still publishes
    /// `BUTTON_CONTINUE`. Stronger than [`Proof::ChatClosed`] alone when a
    /// level-up IF tree remains reachable from an open root while
    /// `main_modal` is already -1 (setstat FireGiant prep).
    NoActiveContinue,
    /// Side tab `index` is bound (`side_icon[i] != -1`). rs2b0t
    /// `mainlandAccount` checks tab 3 after relog — the tutorial UI lock
    /// refresh. The overlay can stay up even when the skip varp stuck.
    SideTabAvailable { index: i32 },
    /// `varp(id) >= min`: a transmitted varp's value. The snapshot's
    /// varp table only lists varps the server transmitted (`cache.varps`
    /// definitions), so an absent id fails closed — never a fake 0.
    Varp { id: i32, min: i32 },
    /// `varp(id) == value`: an exact transmitted varp value. An absent id
    /// fails closed, just like [`Proof::Varp`].
    VarpExact { id: i32, value: i32 },
    /// `varbit(id) == value`: a cache-backed bit range. Snapshot rows carry no
    /// per-index receive receipt, so the base observation is Unknown. The
    /// proof remains false unless `observed_base_varp` witnesses the selected
    /// definition's base-varp index and current value.
    /// A step wait arm requires that same step to be `ObserveVarbit` with the
    /// same id.
    /// A terminal proof requires an `ObserveVarbit` step with the same id
    /// anywhere in the scenario, not necessarily as the last step.
    VarbitEquals {
        id: i32,
        value: i32,
        observed_base_varp: Option<ObservedVarpWitness>,
    },
    /// `stat(id) >= min`: a decoded stat-family value. `id == 16` is run
    /// energy; every other id reads the snapshot stat table's effective
    /// level.
    Stat { id: i32, min: i32 },
    /// `stat(id) <= max`: sustain polls (energy/HP below a refill line).
    StatAtMost { id: i32, max: i32 },
    /// The newest `MESSAGE_GAME`/`MESSAGE_PRIVATE` line contains `needle`.
    /// Newest-line only: a matching line that a later line has covered does
    /// not satisfy this arm, and a line already at the head when the step
    /// began does. A step that needs a line newer than a baseline (a
    /// post-relog `getvar` reply, or a two-message burst whose first line a
    /// second message covers in the same poll) uses [`Proof::FreshChat`],
    /// [`Proof::FreshTutorial`], or [`Proof::FreshChatSincePreviousStep`]
    /// instead.
    Chat { needle: &'static str },
    /// A fresh post-relog `get tutorial: 1000` reply newer than the
    /// post-relog chat baseline the runner latched when this step began
    /// (or a post-relog chat-modal `tutorial 1000`, which login clears).
    /// A plain [`Proof::Chat`] `contains` can be satisfied by a chat line
    /// latched before the relog in the same game tick the reseed is sent; this
    /// arm cannot. The runner captures the baseline at step start and
    /// checks [`crate::tutorial::tutorial_confirmed`]; a bare
    /// [`Proof::check`] without that runner baseline fails closed.
    FreshTutorial,
    /// A system-chat line containing `needle` that is newer than the
    /// post-step chat baseline the runner latched when this step began. The
    /// generic form of [`Proof::FreshTutorial`]: a plain [`Proof::Chat`]
    /// `contains` can match a line from before a relog, so a post-relog
    /// `getvar` reply must come from this arm. The runner captures the baseline
    /// at step start; a bare [`Proof::check`] without it fails closed.
    FreshChat { needle: &'static str },
    /// A chat line containing `needle` that is newer than the chat baseline
    /// the runner latched when the *previous* step began. A watch chain can
    /// need a line that content may send while the preceding watch is still
    /// running: the agility-arena first-tag prompt can arrive during the
    /// obstacle-XP watch, before the prompt watch begins, and its second
    /// line covers the matching first line at the head. A baseline from
    /// this step's own start would miss that prompt; a whole-history scan
    /// would also accept a prompt from before the previous watch. When
    /// this arm is the first step, the baseline falls back to this step's
    /// start. A bare [`Proof::check`] without the runner baseline fails
    /// closed.
    FreshChatSincePreviousStep { needle: &'static str },
    /// A fresh system-chat quest-completion line and the exact visible
    /// completion-scroll text in the expected main-interface root/component.
    /// The runner captures the chat baseline when the step begins; a bare
    /// snapshot check fails closed.
    FreshQuestCompletion {
        chat_needle: &'static str,
        main_root_component_id: i32,
        component_id: i32,
        text: &'static str,
    },
    /// An exact system-chat confirmation from `::speed` that is newer than
    /// the runner's pre-send chat baseline. A confirmation already in the
    /// ring is stale; a bare [`Proof::check`] without the baseline fails
    /// closed.
    WorldSpeedChanged { ms: u32 },
    /// Skill `id`'s XP rose by at least `min` since StartScript, or since
    /// its first XP watch when the scenario has no script-start boundary.
    StatXpGain { id: i32, min: i32 },
    /// Skill `id`'s XP rose by at least `min` since this specific step began.
    /// Unlike [`Proof::StatXpGain`], an earlier step's gain cannot satisfy it.
    FreshStatXpGain { id: i32, min: i32 },
    /// Skill `id`'s XP increased by at least `min` from a runner-captured
    /// stat baseline. Bare checks fail closed.
    XpDelta { id: i32, min: i32 },
    /// An NPC of `r#type` stands on the tile.
    NpcAt { r#type: usize, x: i32, z: i32 },
    /// An NPC of the obj `r#type` id stands within chebyshev `radius` of
    /// the player on the player's level.
    NpcNear { r#type: usize, radius: i32 },
    /// None of the exact NPC ids stands within `radius` of the player.
    /// Requires an in-game player tile and therefore fails closed while
    /// loading or disconnected.
    NpcIdsAbsentNear { ids: &'static [usize], radius: i32 },
    /// No listed public ground item remains in this bounded field.
    /// Requires the player inside the loaded field and fails closed otherwise.
    /// Its budget counts observed game ticks (one per `PLAYER_INFO`), not
    /// other dirty snapshots.
    GroundItemIdsAbsentNear {
        ids: &'static [i32],
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    /// An NPC with exact `name` stands within a bounded world area.
    NpcNameNear {
        name: &'static str,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    /// An NPC with exact `name` currently targets the local player.
    /// Fail-closed when `self_slot` is unset or the face target is missing.
    NpcNameTargetingLocal { name: &'static str },
    /// A live, unengaged named NPC is within the player's radius and can
    /// see the player through the observed scene collision grid.
    NpcNameUnengagedInSight { name: &'static str, radius: i32 },
    /// The local player currently targets an NPC with exact `name`.
    /// Fail-closed when `self_slot`, the local actor target, or NPC identity is
    /// unavailable.
    LocalTargetingNpcName { name: &'static str },
    /// A placed loc of exact `id` stands within chebyshev `radius` of
    /// `(x, z, level)` on the snapshot loc sweep.
    LocIdNear {
        id: i32,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    /// A placed loc of exact `id` within chebyshev `radius` of
    /// `(x, z, level)` has (`present`) or lacks an action matching `action`
    /// (`/^action/i`). Missing loc facts fail closed.
    LocActionNear {
        id: i32,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
        action: &'static str,
        present: bool,
    },
    /// Player is offline (`!ingame`) after a clean IF_BUTTON logout — the
    /// prepare-fixture save receipt arm. Fail-closed while still ingame.
    LoggedOut,
    /// The client is in game with the playable scene fully built.
    IngameScene2,
    /// Headed render diagnostic: ingame scene 2, no modals, on tile, fixed
    /// orbit yaw/pitch (capture gate — not a visual correctness claim).
    RenderViewReady {
        x: i32,
        z: i32,
        level: i32,
        orbit_yaw: i32,
        orbit_pitch: i32,
    },
    /// Every child predicate must hold. Runner construction rejects nested
    /// `MenuHasEntry` and `VarbitEquals` in wait arms and terminal proofs.
    /// Use top-level observation proofs with their matching steps instead.
    /// Construction also rejects both observations, at any depth, in sustain
    /// polls, stall-combat guards, fixture prerequisites, loot-style wait
    /// arms, and native seed-deposit wait arms. These sites use snapshot-only
    /// checks and cannot observe the client.
    All(&'static [Proof]),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeltaBaselineKind {
    InventoryItem,
    StatXp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeltaBaseline {
    pub(crate) kind: DeltaBaselineKind,
    pub(crate) id: i32,
    pub(crate) value: i32,
    pub(crate) session: u64,
}

/// Parse one exact system-chat speed confirmation.
fn world_speed_from_line(line: &ChatLineView) -> Option<u32> {
    if line.type_ != 0 || line.username.is_some() {
        return None;
    }
    line.text
        .strip_prefix("World speed was changed to ")?
        .strip_suffix("ms")?
        .parse::<u32>()
        .ok()
}

/// Newest speed confirmation newer than a command's chat-sequence baseline.
pub(crate) fn world_speed_confirmation_after(
    snap: &GameSnapshot,
    baseline: i32,
) -> Option<(u32, i32)> {
    snap.chat_lines()
        .iter()
        .filter(|line| line.sequence > baseline)
        .find_map(|line| world_speed_from_line(line).map(|ms| (ms, line.sequence)))
}

/// Whether a chat line newer than `baseline` contains `needle`. Backs
/// [`Proof::FreshChat`] (step-start baseline) and
/// [`Proof::FreshChatSincePreviousStep`] (previous-step baseline); the
/// runner supplies the baseline.
pub(crate) fn fresh_chat_contains(snap: &GameSnapshot, baseline: i32, needle: &str) -> bool {
    snap.chat_lines()
        .iter()
        .any(|line| line.sequence > baseline && line.text.contains(needle))
}

/// Whether fresh completion chat and the named visible main-interface
/// component are both present in the current observation.
pub(crate) fn fresh_quest_completion_contains(
    chat_lines: &[ChatLineView],
    widgets: &[WidgetView],
    baseline: i32,
    chat_needle: &str,
    main_root_component_id: i32,
    component_id: i32,
    text: &str,
) -> bool {
    chat_lines.iter().any(|line| {
        line.type_ == 0
            && line.username.is_none()
            && line.sequence > baseline
            && line.text.contains(chat_needle)
    }) && widgets.iter().any(|widget| {
        widget.root == WidgetRoot::Main
            && widget.root_component_id == main_root_component_id
            && widget.component_id == component_id
            && !widget.hidden
            && widget.text.as_deref() == Some(text)
    })
}

/// Whether the snapshot's player tile stands inside the inclusive
/// rectangle on `level`. Backs [`Proof::VisitedWithin`]; the runner
/// latches it per step over observed dirty snapshots.
pub(crate) fn visited_within_contains(
    snap: &GameSnapshot,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    level: i32,
) -> bool {
    snap.tile().is_some_and(|(tx, tz, tl)| {
        tl == level && (min_x..=max_x).contains(&tx) && (min_z..=max_z).contains(&tz)
    })
}

impl Proof {
    /// The predicate's evidence name (also the JSON `predicate` field).
    pub fn name(&self) -> String {
        match self {
            Proof::Item { name, count } => format!("has_item({name})>={count}"),
            Proof::ItemAtMost { name, count } => format!("has_item({name})<={count}"),
            Proof::ItemId { id, count } => format!("has_item_id({id})>={count}"),
            Proof::ItemIdAtMost { id, count } => format!("has_item_id({id})<={count}"),
            Proof::ProductDelta { id, count } => format!("product_delta({id})>={count}"),
            Proof::InputConsumed { id, count } => format!("input_consumed({id})>={count}"),
            Proof::ItemIdAny { ids, count } => format!(
                "has_item_id_any({})>={count}",
                ids.iter().map(i32::to_string).collect::<Vec<_>>().join(",")
            ),
            Proof::ItemIdInFullPack { id, count } => {
                format!("has_item_id({id})>={count}_in_full_pack")
            }
            Proof::ClueReplaced { seeded } => format!("clue_replaced({seeded})"),
            Proof::ClueProtectWindow { seeded } => format!("clue_protect_window({seeded})"),

            Proof::EquipmentId { id } => format!("has_equipment_id({id})"),
            Proof::BankItem { name, count } => format!("fresh_bank_item({name})>={count}"),
            Proof::BankItemAtMost { name, count } => format!("fresh_bank_item({name})<={count}"),
            Proof::BankItemId { id, count } => format!("fresh_bank_item_id({id})>={count}"),
            Proof::BankItemIdAny { ids, count } => format!(
                "fresh_bank_item_id_any({})>={count}",
                ids.iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Proof::BankItemIdAtMost { id, count } => {
                format!("fresh_bank_item_id({id})<={count}")
            }
            Proof::BankClosed => "bank_closed".to_string(),
            Proof::AmountPrompt => "amount_prompt".to_string(),
            Proof::CameraDelta => "camera_delta".to_string(),
            Proof::BankOpen => "bank_open".to_string(),
            Proof::Arrived { x, z, level } => format!("arrived({x},{z},{level})"),
            Proof::ArrivedNear {
                x,
                z,
                level,
                radius,
            } => format!("arrived_near({x},{z},{level},{radius})"),
            Proof::VisitedWithin {
                min_x,
                max_x,
                min_z,
                max_z,
                level,
            } => format!("visited_within({min_x}..={max_x},{min_z}..={max_z},{level})"),
            Proof::MenuHasEntry { operation, target } => {
                format!("menu_has_entry({operation:?},{target:?})")
            }
            Proof::ActorChatStyle { actor, colour, effect } => {
                format!("actor_chat_style({actor:?},{colour},{effect})")
            }
            Proof::OverheadText { actor, text } => format!("overhead_text({actor:?},{text:?})"),
            Proof::OverheadTextLifetime { actor, text } => {
                format!("overhead_text_lifetime({actor:?},{text:?})")
            }
            Proof::ArrivedRing {
                x,
                z,
                level,
                min,
                max,
            } => format!("arrived_ring({x},{z},{level},{min}..={max})"),
            Proof::ScriptReceipt { prefix } => format!("script_receipt({prefix})"),
            Proof::ScriptRunning => "script_running".to_string(),
            Proof::ScriptIdle => "script_idle".to_string(),
            Proof::EssenceMine => "in_essence_mine".to_string(),
            Proof::ChatChoice => "chat_choice".to_string(),
            Proof::QuestDone { name } => format!("quest_done({name})"),
            Proof::TutorialClosed => "tutorial_closed".to_string(),
            Proof::ChatClosed => "chat_closed".to_string(),
            Proof::ActiveContinue => "active_continue".to_string(),
            Proof::NoActiveContinue => "no_active_continue".to_string(),
            Proof::SideTabAvailable { index } => format!("side_tab({index})_available"),
            Proof::Varp { id, min } => format!("varp({id})>={min}"),
            Proof::VarpExact { id, value } => format!("varp({id})=={value}"),
            Proof::VarbitEquals { id, value, .. } => format!("varbit({id})=={value}"),
            Proof::Stat { id, min } => format!("stat({id})>={min}"),
            Proof::StatAtMost { id, max } => format!("stat({id})<={max}"),
            Proof::Chat { needle } => format!("chat(contains \"{needle}\")"),
            Proof::FreshTutorial => format!(
                "fresh_chat(contains \"{}\")",
                crate::tutorial::TUTORIAL_CHAT_NEEDLE
            ),
            Proof::FreshChat { needle } => format!("fresh_chat(contains \"{needle}\")"),
            Proof::FreshChatSincePreviousStep { needle } => {
                format!("fresh_chat_since_previous_step(contains \"{needle}\")")
            }
            Proof::FreshQuestCompletion {
                chat_needle,
                main_root_component_id,
                component_id,
                text,
            } => format!(
                "fresh_quest_completion(chat contains \"{chat_needle}\",main={main_root_component_id}/{component_id}=\"{text}\")"
            ),
            Proof::WorldSpeedChanged { ms } => format!("world_speed_changed({ms}ms)"),
            Proof::StatXpGain { id, min } => format!("stat_xp_gain({id})>={min}"),
            Proof::FreshStatXpGain { id, min } => {
                format!("fresh_stat_xp_gain({id})>={min}")
            }
            Proof::XpDelta { id, min } => format!("xp_delta({id})>={min}"),
            Proof::NpcAt { r#type, x, z } => format!("npc({type})@({x},{z})"),
            Proof::NpcNear { r#type, radius } => format!("npc_near({type},{radius})"),
            Proof::NpcIdsAbsentNear { ids, radius } => {
                format!(
                    "npc_ids_absent_near({},{radius})",
                    ids.iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            }
            Proof::GroundItemIdsAbsentNear {
                ids,
                x,
                z,
                level,
                radius,
            } => {
                format!("ground_item_ids_absent_near({ids:?},{x},{z},{level},r{radius})")
            }
            Proof::NpcNameNear {
                name,
                x,
                z,
                level,
                radius,
            } => format!("npc_name({name})@({x},{z},{level},r{radius})"),
            Proof::NpcNameTargetingLocal { name } => {
                format!("npc_name({name})_targeting_local")
            }
            Proof::NpcNameUnengagedInSight { name, radius } => {
                format!("npc_name({name})_unengaged_in_sight(r{radius})")
            }
            Proof::LocalTargetingNpcName { name } => {
                format!("local_targeting_npc_name({name})")
            }
            Proof::LocIdNear {
                id,
                x,
                z,
                level,
                radius,
            } => format!("loc_id({id})@({x},{z},{level},r{radius})"),
            Proof::LocActionNear {
                id,
                x,
                z,
                level,
                radius,
                action,
                present,
            } => {
                let rel = if *present { "has" } else { "lacks" };
                format!("loc_id({id})@({x},{z},{level},r{radius})_{rel}_{action}")
            }
            Proof::LoggedOut => "logged_out".to_string(),
            Proof::IngameScene2 => "ingame_scene_2".to_string(),
            Proof::RenderViewReady {
                x,
                z,
                level,
                orbit_yaw,
                orbit_pitch,
            } => format!("render_view_ready({x},{z},{level},yaw={orbit_yaw},pitch={orbit_pitch})"),
            Proof::All(proofs) => format!("all({} predicates)", proofs.len()),
        }
    }

    /// Capture only the exact inventory/stat baselines named by this proof.
    /// The runner calls this when the proof is armed, never on an unarmed poll.
    pub(crate) fn capture_delta_baselines(
        &self,
        snap: &GameSnapshot,
        session: u64,
        baselines: &mut Vec<DeltaBaseline>,
    ) {
        match self {
            Proof::All(proofs) => {
                for proof in *proofs {
                    proof.capture_delta_baselines(snap, session, baselines);
                }
            }
            Proof::ProductDelta { id, .. } | Proof::InputConsumed { id, .. }
                if snap.ingame() && snap.scene_state() == 2 && snap.inventory_ready() =>
            {
                push_delta_baseline(
                    baselines,
                    DeltaBaselineKind::InventoryItem,
                    *id,
                    inv_id_count(snap, *id),
                    session,
                );
            }
            Proof::XpDelta { id, .. } if snap.ingame() && snap.scene_state() == 2 => {
                if let Some(value) = stat_xp(snap, *id) {
                    push_delta_baseline(baselines, DeltaBaselineKind::StatXp, *id, value, session);
                }
            }
            _ => {}
        }
    }

    /// Whether the predicate holds on `snap`. `names` resolves `Item`
    /// predicates (name → obj id); `None` when the runner has no obj
    /// table, which makes every `Item` predicate fail.
    pub fn check(&self, snap: &GameSnapshot, names: Option<&ObjNames>) -> bool {
        self.check_with_xp_baselines(snap, names, None)
    }

    /// Like [`Proof::check`], but `StatXpGain` reads the runner's cumulative
    /// XP baselines (`None` makes every `StatXpGain` fail).
    pub fn check_with_xp_baselines(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        xp_baselines: Option<&[(i32, i32)]>,
    ) -> bool {
        self.check_with_xp_context(snap, names, xp_baselines, None)
    }

    /// Like [`Proof::check_with_xp_baselines`], with the current step's
    /// independently captured XP baseline for [`Proof::FreshStatXpGain`].
    pub fn check_with_xp_context(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        xp_baselines: Option<&[(i32, i32)]>,
        fresh_xp_baseline: Option<(i32, i32)>,
    ) -> bool {
        self.check_with_delta_context(snap, names, xp_baselines, fresh_xp_baseline, None)
    }

    pub(crate) fn check_with_delta_context(
        &self,
        snap: &GameSnapshot,
        names: Option<&ObjNames>,
        xp_baselines: Option<&[(i32, i32)]>,
        fresh_xp_baseline: Option<(i32, i32)>,
        delta_baselines: Option<&[DeltaBaseline]>,
    ) -> bool {
        match self {
            Proof::All(proofs) => proofs.iter().all(|proof| {
                proof.check_with_delta_context(
                    snap,
                    names,
                    xp_baselines,
                    fresh_xp_baseline,
                    delta_baselines,
                )
            }),
            Proof::Item { name, count } => {
                // Sum every inv stack whose def name matches. `by_name`
                // returns the *lowest* id (a stub "Coins" at id 0/1), so
                // a 5000-stack of obj 995 would fail closed.
                let Some(names) = names else {
                    return false;
                };
                let got: i32 = snap
                    .inv()
                    .iter()
                    .filter(|(id, _)| names.name(*id) == Some(*name))
                    .map(|(_, n)| *n)
                    .sum();
                got >= *count
            }
            Proof::ItemAtMost { name, count } => {
                // Same name resolution as `Item`: fail closed without an
                // obj table, never a fake 0 (a run with no table could
                // otherwise "consume" everything).
                let Some(names) = names else {
                    return false;
                };
                let got: i32 = snap
                    .inv()
                    .iter()
                    .filter(|(id, _)| names.name(*id) == Some(*name))
                    .map(|(_, n)| *n)
                    .sum();
                got <= *count
            }
            Proof::ItemId { id, count } => inv_id_count(snap, *id) >= *count,
            Proof::ItemIdAtMost { id, count } => inv_id_count(snap, *id) <= *count,
            Proof::ProductDelta { id, count } => {
                let Some(baseline) = delta_baselines.and_then(|rows| {
                    rows.iter()
                        .find(|row| row.kind == DeltaBaselineKind::InventoryItem && row.id == *id)
                }) else {
                    return false;
                };
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.inventory_ready()
                    && inv_id_count(snap, *id).saturating_sub(baseline.value) >= *count
            }
            Proof::InputConsumed { id, count } => {
                let Some(baseline) = delta_baselines.and_then(|rows| {
                    rows.iter()
                        .find(|row| row.kind == DeltaBaselineKind::InventoryItem && row.id == *id)
                }) else {
                    return false;
                };
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.inventory_ready()
                    && baseline.value.saturating_sub(inv_id_count(snap, *id)) >= *count
            }
            Proof::ItemIdAny { ids, count } => {
                ids.iter().map(|id| inv_id_count(snap, *id)).sum::<i32>() >= *count
            }
            Proof::ItemIdInFullPack { id, count } => {
                let capacity = snap.inventory_size();
                capacity > 0
                    && snap.inv().len() >= capacity as usize
                    && inv_id_count(snap, *id) >= *count
            }
            Proof::ClueReplaced { seeded } => {
                if !snap.ingame() || snap.scene_state() != 2 {
                    return false;
                }
                let Some(names) = names else {
                    return false;
                };
                if inv_id_count(snap, *seeded) > 0 {
                    return false;
                }
                snap.inv().iter().any(|(id, count)| {
                    *count > 0
                        && *id != *seeded
                        && matches!(names.name(*id), Some("Clue scroll") | Some("Casket"))
                })
            }
            Proof::EquipmentId { id } => snap.equipment().iter().any(|item| item.def.id == *id),
            Proof::BankItem { name, count } | Proof::BankItemAtMost { name, count } => {
                if !snap.ingame()
                    || snap.scene_state() != 2
                    || snap.bank_component_id() < 0
                    || !snap.bank_loaded()
                {
                    return false;
                }
                let Some(names) = names else {
                    return false;
                };
                let got: i32 = snap
                    .bank()
                    .iter()
                    .filter(|row| names.name(row.def.id) == Some(*name))
                    .map(|row| row.count)
                    .sum();
                if matches!(self, Proof::BankItem { .. }) {
                    got >= *count
                } else {
                    got <= *count
                }
            }
            Proof::BankItemId { id, count } | Proof::BankItemIdAtMost { id, count } => {
                if !fresh_bank(snap) {
                    return false;
                }
                let got: i32 = snap
                    .bank()
                    .iter()
                    .filter(|row| row.def.id == *id)
                    .map(|row| row.count)
                    .sum();
                if matches!(self, Proof::BankItemId { .. }) {
                    got >= *count
                } else {
                    got <= *count
                }
            }
            Proof::BankItemIdAny { ids, count } => {
                if !fresh_bank(snap) {
                    return false;
                }
                let got: i32 = snap
                    .bank()
                    .iter()
                    .filter(|row| ids.contains(&row.def.id))
                    .map(|row| row.count)
                    .sum();
                got >= *count
            }
            Proof::BankClosed => {
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.bank_component_id() < 0
                    && !snap.bank_loaded()
            }
            Proof::AmountPrompt => snap.ingame() && snap.count_dialog_open(),
            Proof::CameraDelta => false,
            Proof::Arrived { x, z, level } => snap.tile().is_some_and(|(tx, tz, tl)| {
                arrived(
                    Tile {
                        x: tx,
                        z: tz,
                        level: tl,
                    },
                    Tile {
                        x: *x,
                        z: *z,
                        level: *level,
                    },
                    true,
                )
            }),
            Proof::ArrivedNear {
                x,
                z,
                level,
                radius,
            } => snap.tile().is_some_and(|(tx, tz, tl)| {
                tl == *level
                    && chebyshev(
                        Tile {
                            x: tx,
                            z: tz,
                            level: tl,
                        },
                        Tile {
                            x: *x,
                            z: *z,
                            level: *level,
                        },
                    ) <= *radius
            }),
            Proof::BankOpen => fresh_bank(snap),
            Proof::ArrivedRing {
                x,
                z,
                level,
                min,
                max,
            } => snap.tile().is_some_and(|(tx, tz, tl)| {
                let here = Tile {
                    x: tx,
                    z: tz,
                    level: tl,
                };
                let center = Tile {
                    x: *x,
                    z: *z,
                    level: *level,
                };
                tl == *level && (*min..=*max).contains(&chebyshev(here, center))
            }),
            // Lifecycle and receipt proofs are host-fed, never snapshot state.
            Proof::ScriptReceipt { .. }
            | Proof::ScriptRunning
            | Proof::ScriptIdle
            | Proof::ClueProtectWindow { .. } => false,
            Proof::EssenceMine => snap.tile().is_some_and(|(tx, tz, tl)| {
                nav_planner::essence::in_essence_mine(WorldTile {
                    x: tx,
                    z: tz,
                    level: tl,
                })
            }),
            Proof::ChatChoice => !snap.chat_options().is_empty(),
            Proof::QuestDone { name } => nav_planner::WorldState::from_snapshot(snap)
                .quests
                .contains(*name),
            Proof::TutorialClosed => snap.modals().tutorial == -1,
            Proof::ChatClosed => snap.modals().chat == -1,
            Proof::ActiveContinue => active_continue(snap),
            Proof::NoActiveContinue => !active_continue(snap),
            Proof::SideTabAvailable { index } => snap
                .side_tabs()
                .iter()
                .find(|t| t.index == *index)
                .is_some_and(|t| t.available),
            Proof::Varp { id, min } => snap
                .varps()
                .iter()
                .find(|v| v.index == *id)
                .is_some_and(|v| v.value >= *min),
            Proof::VarpExact { id, value } => snap
                .varps()
                .iter()
                .find(|v| v.index == *id)
                .is_some_and(|v| v.value == *value),
            Proof::VarbitEquals { .. } => false,
            Proof::Stat { id, min } => stat_value(snap, *id).is_some_and(|v| v >= *min),
            Proof::StatAtMost { id, max } => stat_value(snap, *id).is_some_and(|v| v <= *max),
            // Newest line only (`snap.chat()` is the ring head). A line a
            // later message has covered does not satisfy this arm; the
            // fresh arms below scan the ring against a runner baseline.
            Proof::Chat { needle } => snap.chat().is_some_and(|c| c.contains(needle)),
            // Freshness needs the runner's post-relog baseline (see
            // `ScenarioRunner::holds`); a bare snapshot check fails closed.
            Proof::FreshTutorial => false,
            Proof::FreshChat { .. } => false,
            Proof::FreshChatSincePreviousStep { .. } => false,
            // Fresh chat plus an exact visible quest scroll needs the
            // runner's step-start baseline and full widget observation.
            Proof::FreshQuestCompletion { .. } => false,
            // Visited-latch needs the runner's per-step observation (see
            // `ScenarioRunner::holds`); a bare snapshot check fails closed.
            Proof::VisitedWithin { .. } => false,
            // Freshness needs the runner's pre-send baseline (see
            // `ScenarioRunner::holds`); a bare snapshot check fails closed.
            Proof::WorldSpeedChanged { .. } => false,
            Proof::StatXpGain { id, min } => {
                let Some(baselines) = xp_baselines else {
                    return false;
                };
                let Some(baseline) = baselines.iter().find(|(i, _)| *i == *id).map(|(_, x)| *x)
                else {
                    return false;
                };
                stat_xp(snap, *id).is_some_and(|cur| cur - baseline >= *min)
            }
            Proof::FreshStatXpGain { id, min } => {
                let Some((baseline_id, baseline)) = fresh_xp_baseline else {
                    return false;
                };
                if baseline_id != *id {
                    return false;
                }
                stat_xp(snap, *id).is_some_and(|cur| cur - baseline >= *min)
            }
            Proof::XpDelta { id, min } => {
                let Some(baseline) = delta_baselines.and_then(|rows| {
                    rows.iter()
                        .find(|row| row.kind == DeltaBaselineKind::StatXp && row.id == *id)
                }) else {
                    return false;
                };
                snap.ingame()
                    && snap.scene_state() == 2
                    && stat_xp(snap, *id)
                        .is_some_and(|current| current.saturating_sub(baseline.value) >= *min)
            }
            Proof::NpcAt { r#type, x, z } => snap
                .npcs()
                .iter()
                .any(|n| n.r#type == Some(*r#type) && n.network.x == *x && n.network.z == *z),
            Proof::NpcNear { r#type, radius } => snap.tile().is_some_and(|(tx, tz, tl)| {
                let here = WorldTile {
                    x: tx,
                    z: tz,
                    level: tl,
                };
                snap.npcs().iter().any(|n| {
                    n.r#type == Some(*r#type)
                        && api::query::chebyshev_to(here, n.network) <= *radius
                })
            }),
            Proof::NpcIdsAbsentNear { ids, radius } => snap.tile().is_some_and(|(tx, tz, tl)| {
                let here = WorldTile {
                    x: tx,
                    z: tz,
                    level: tl,
                };
                !snap.npcs().iter().any(|n| {
                    n.r#type.is_some_and(|kind| ids.contains(&kind))
                        && api::query::chebyshev_to(here, n.network) <= *radius
                })
            }),
            Proof::GroundItemIdsAbsentNear {
                x,
                z,
                level,
                radius,
                ..
            } => {
                snap.ingame()
                    && snap.scene_state() == 2
                    && snap.tile().is_some_and(|(px, pz, pl)| {
                        pl == *level && (px - x).abs().max((pz - z).abs()) <= *radius
                    })
                    && !snap
                        .ground_items()
                        .iter()
                        .any(|item| self.ground_guard_contains(item))
            }
            Proof::NpcNameNear {
                name,
                x,
                z,
                level,
                radius,
            } => snap.npcs().iter().any(|npc| {
                npc.name.as_deref() == Some(*name)
                    && api::query::chebyshev_to(
                        npc.network,
                        WorldTile {
                            x: *x,
                            z: *z,
                            level: *level,
                        },
                    ) <= *radius
            }),
            Proof::NpcNameTargetingLocal { name } => {
                let slot = snap.self_slot();
                slot >= 0
                    && snap.npcs().iter().any(|npc| {
                        npc.name.as_deref() == Some(*name)
                            && npc.target.is_some_and(|target| {
                                target.kind == ActorKind::Player && target.index == slot as usize
                            })
                    })
            }
            Proof::NpcNameUnengagedInSight { name, radius } => {
                npc_unengaged_in_sight(snap, name, *radius)
            }
            Proof::LocalTargetingNpcName { name } => {
                if snap.self_slot() < 0 {
                    return false;
                }
                let Some(target) = snap
                    .local_player()
                    .and_then(|player| player.player.actor.target)
                else {
                    return false;
                };
                target.kind == ActorKind::Npc
                    && snap
                        .npcs()
                        .iter()
                        .any(|npc| npc.index == target.index && npc.name.as_deref() == Some(*name))
            }
            Proof::LocIdNear {
                id,
                x,
                z,
                level,
                radius,
            } => loc_ready(snap) && loc_near(snap, *id, *x, *z, *level, *radius).is_some(),
            Proof::LocActionNear {
                id,
                x,
                z,
                level,
                radius,
                action,
                present,
            } => {
                if !loc_ready(snap) {
                    return false;
                }
                let has = loc_near(snap, *id, *x, *z, *level, *radius)
                    .is_some_and(|loc| loc_action_matches(loc, action));
                has == *present
            }
            Proof::MenuHasEntry { .. }
            | Proof::ActorChatStyle { .. }
            | Proof::OverheadText { .. }
            | Proof::OverheadTextLifetime { .. } => false,
            Proof::LoggedOut => !snap.ingame(),
            Proof::IngameScene2 => snap.ingame() && snap.scene_state() == 2,
            Proof::RenderViewReady {
                x,
                z,
                level,
                orbit_yaw,
                orbit_pitch,
            } => render_view_ready(snap, *x, *z, *level, *orbit_yaw, *orbit_pitch),
        }
    }
}

fn npc_unengaged_in_sight(snap: &GameSnapshot, name: &str, radius: i32) -> bool {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};

    let Some((x, z, level)) = snap.tile() else {
        return false;
    };
    let scene = snap.scene();
    if !snap.ingame() || snap.scene_state() != 2 || !scene.available || scene.level != level {
        return false;
    }
    let flags = |lx: i32, lz: i32| {
        if lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height {
            return None;
        }
        scene
            .collision_flags
            .get((lx * scene.height + lz) as usize)
            .copied()
    };
    let player_tile = WorldTile { x, z, level };
    let player = Footprint {
        lx: x - scene.base_x,
        lz: z - scene.base_z,
        size: 1,
    };
    if flags(player.lx, player.lz).is_none() {
        return false;
    }
    snap.npcs().iter().any(|npc| {
        let tile = npc.network;
        let source = Footprint {
            lx: tile.x - scene.base_x,
            lz: tile.z - scene.base_z,
            size: npc.size,
        };
        npc.name.as_deref() == Some(name)
            && tile.level == level
            && api::query::chebyshev_to(tile, player_tile) <= radius
            && !npc.in_combat
            && npc.target.is_none()
            && (npc.total_health == 0 || npc.health > 0)
            && flags(source.lx, source.lz).is_some()
            && has_line_of_sight_local(&flags, source, player)
    })
}

fn render_view_ready(
    snap: &GameSnapshot,
    x: i32,
    z: i32,
    level: i32,
    orbit_yaw: i32,
    orbit_pitch: i32,
) -> bool {
    if !snap.ingame() || snap.scene_state() != 2 {
        return false;
    }
    let m = snap.modals();
    if m.main != -1 || m.side != -1 || m.chat != -1 || m.tutorial != -1 {
        return false;
    }
    if snap.chat_continue_component_id() != -1 {
        return false;
    }
    let cam = snap.camera();
    if (cam.orbit_yaw & 0x7ff) != (orbit_yaw & 0x7ff) || cam.orbit_pitch != orbit_pitch {
        return false;
    }
    snap.tile().is_some_and(|(tx, tz, tl)| {
        arrived(
            Tile {
                x: tx,
                z: tz,
                level: tl,
            },
            Tile { x, z, level },
            true,
        )
    })
}

fn inv_id_count(snap: &GameSnapshot, id: i32) -> i32 {
    snap.inv()
        .iter()
        .filter(|(item_id, _)| *item_id == id)
        .map(|(_, count)| *count)
        .sum()
}
fn push_delta_baseline(
    baselines: &mut Vec<DeltaBaseline>,
    kind: DeltaBaselineKind,
    id: i32,
    value: i32,
    session: u64,
) {
    if !baselines
        .iter()
        .any(|baseline| baseline.kind == kind && baseline.id == id && baseline.session == session)
    {
        baselines.push(DeltaBaseline {
            kind,
            id,
            value,
            session,
        });
    }
}

fn fresh_bank(snap: &GameSnapshot) -> bool {
    snap.ingame() && snap.scene_state() == 2 && snap.bank_component_id() >= 0 && snap.bank_loaded()
}

/// The single native continuation predicate used by both positive and
/// settled proofs, so they cannot drift into inconsistent inverses.
fn active_continue(snap: &GameSnapshot) -> bool {
    // BUTTON_CONTINUE == 6 (client::config::if_type::ButtonType).
    const BUTTON_CONTINUE: i32 = 6;
    snap.chat_continue_component_id() != -1
        || snap.modals().chat != -1
        || snap
            .widgets()
            .iter()
            .any(|w| w.button_type == BUTTON_CONTINUE)
}

/// XP for skill `id` from the snapshot stat table (`None` when absent).
fn stat_xp(snap: &GameSnapshot, id: i32) -> Option<i32> {
    snap.stats().iter().find(|s| s.index == id).map(|s| s.xp)
}

fn loc_ready(snap: &GameSnapshot) -> bool {
    snap.ingame() && snap.scene_state() == 2
}

fn loc_near(
    snap: &GameSnapshot,
    id: i32,
    x: i32,
    z: i32,
    level: i32,
    radius: i32,
) -> Option<&LocView> {
    snap.locs().iter().find(|loc| {
        loc.id == id
            && loc.tile.level == level
            && (loc.tile.x - x).abs().max((loc.tile.z - z).abs()) <= radius
    })
}

fn loc_action_matches(loc: &LocView, action: &str) -> bool {
    let wanted = action.trim().to_ascii_lowercase();
    loc.actions.iter().flatten().any(|op| {
        let got = op.trim().to_ascii_lowercase();
        got == wanted || got.starts_with(&wanted)
    })
}

/// A decoded stat-family value: run energy (id 16) from the run energy
/// stat, every other id from the snapshot's 25-slot effective-level
/// table (`None` for ids outside it, which fail closed).
fn stat_value(snap: &GameSnapshot, id: i32) -> Option<i32> {
    match id {
        16 => Some(snap.runenergy()),
        id => snap
            .stats()
            .iter()
            .find(|s| s.index == id)
            .map(|s| s.effective),
    }
}

impl Proof {
    pub(crate) fn ground_guard_contains(&self, item: &GroundItemView) -> bool {
        match self {
            Self::GroundItemIdsAbsentNear {
                ids,
                x,
                z,
                level,
                radius,
            } => {
                item.count > 0
                    && ids.contains(&item.def.id)
                    && item.tile.level == *level
                    && (item.tile.x - x).abs().max((item.tile.z - z).abs()) <= *radius
            }
            _ => false,
        }
    }
}
