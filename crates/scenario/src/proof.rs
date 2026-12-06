//! Proof predicates: named assertions over a `GameSnapshot`. A step's
//! evidence arm and a scenario's terminal proof are the same type, so the
//! JSON evidence can name exactly which predicate passed or failed.

mod chat;
mod checks;
mod inventory;
mod names;
mod npcs;

pub(crate) use chat::{
    fresh_chat_contains, fresh_quest_completion_contains, world_speed_confirmation_after,
    FreshQuestCompletionInputs,
};
pub(crate) use checks::visited_within_contains;

use api::snapshot::{MenuOperation, MenuTargetSelector};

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
