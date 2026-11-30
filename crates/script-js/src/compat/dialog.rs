//! Rust-owned chat-dialogue sequencing for `openDialogue` / `driveDialog` /
//! `talkThrough`, the `dialog` [`crate::machine`] family.
//!
//! JavaScript passes the NPC name, preferred fragments, optional gap and the
//! caller's `log`, and awaits the bool. Matching, the 120-step cap,
//! open/gap bounds, continue-vs-choice, pause-latch quiet, pending abort,
//! the frozen log lines and completion stay here. Game actions reuse the
//! existing FlatBuffer `npc` / `continue` / `answer` verbs.

use crate::compat::reach_entity::{NpcReach, NpcReachOpts, TalkExpect};
use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
#[cfg(test)]
use crate::scene::observed::Ops;
use crate::scene::observed::{self, Scene, Text};
use api::snapshot::{AttackActor, AttackMarks};
use script::dialogue_outcome::DialogueOutcome;
use script::interact::InteractReq;
use script::quester::families::dialogue::PageAcknowledgement;
use serde::Deserialize;
use serde_json::json;

/// Frozen page-turn quiet. A scene that walks an NPC about wants its caller
/// to name more via `gapMs`.
pub const DIALOG_GAP_MS: u64 = 1_500;
/// Frozen `openDialogue` wait for the first chat page.
pub const DIALOGUE_OPEN_MS: u64 = 8_000;
/// Frozen drive loop bound (`for (let i = 0; i < 120; i++)`).
pub const DRIVE_STEPS: u32 = 120;
/// Bound for a dialogue page acknowledgement.
pub const PAGE_ACK_MS: u64 = 3_000;
/// Frozen `delayTicks(1)` after a continue ack.
pub const CONTINUE_TICKS: u64 = 1;
/// Frozen `delayTicks(2)` after a choice ack.
pub const CHOICE_TICKS: u64 = 2;

/// The posted scene wire value for a player target.
const PLAYER_TARGET_KIND: i32 = 2;

fn targets_local_player(target_kind: i32, target_index: i32, self_slot: i32) -> bool {
    self_slot >= 0 && target_kind == PLAYER_TARGET_KIND && target_index == self_slot
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Npc {
    name: Text,
    actions: Ops,
    distance: i32,
    index: i32,
    target_kind: i32,
    target_index: i32,
    animation: i32,
}

/// The posted facts this module decides from, read from the isolate scene.
#[derive(Clone)]
struct NativeObservation {
    ingame: bool,
    tick: u64,
    hold: bool,
    ours: bool,
    chat_modal_id: i32,
    chat_continue: bool,
    chat_page_fingerprint: u64,
    chat_options: Vec<String>,
    bank_open: bool,
    /// The local player's combat cycle. Self-damage can raise this without
    /// identifying an attacker.
    in_combat: bool,
    /// A visible NPC or player targets the local player's slot.
    attacker_evidence: bool,
    /// A visible NPC or player attacks the local player
    /// (`api::snapshot::AttackActor::attacks`).
    attacker: bool,
    /// The local player's attack marks as posted; `None` when absent.
    attack_marks: Option<AttackMarks>,
    #[cfg(test)]
    npcs: Vec<Npc>,
    #[cfg(test)]
    players: Vec<observed::PlayerRow>,
}

impl NativeObservation {
    /// A logout forgets the session: only pages posted since login count.
    /// The tick is always the last posted one.
    fn from_scene(scene: &Scene) -> Self {
        let session = scene.since_login();
        let chat_options = session
            .chat_options()
            .map_or(&[][..], |rows| rows.as_slice());
        let self_slot = session.self_slot().unwrap_or(-1);
        let attacker_evidence = self_slot >= 0
            && (session.npcs().is_some_and(|npcs| {
                npcs.iter()
                    .any(|npc| targets_local_player(npc.target_kind, npc.target_index, self_slot))
            }) || session.players().is_some_and(|players| {
                players.iter().any(|player| {
                    targets_local_player(player.target_kind, player.target_index, self_slot)
                })
            }));
        // The dialog does not follow which NPC it talks to, so no actor is
        // the partner: a partner beside the player counts as an attacker
        // here, as every facing actor did before the shared rule.
        let attacker = self_slot >= 0
            && (session.npcs().is_some_and(|npcs| {
                npcs.iter().any(|npc| {
                    AttackActor {
                        targets_local_player: targets_local_player(
                            npc.target_kind,
                            npc.target_index,
                            self_slot,
                        ),
                        animation: npc.animation,
                        distance: npc.distance,
                        size: npc.size,
                        partner: false,
                    }
                    .attacks()
                })
            }) || session.players().is_some_and(|players| {
                players.iter().any(|player| {
                    AttackActor {
                        targets_local_player: targets_local_player(
                            player.target_kind,
                            player.target_index,
                            self_slot,
                        ),
                        animation: player.animation,
                        distance: player.distance,
                        size: 1,
                        partner: false,
                    }
                    .attacks()
                })
            }));
        Self {
            ingame: session.ingame().unwrap_or(false),
            tick: scene.tick().unwrap_or(0),
            hold: session.hold().unwrap_or(false),
            ours: session.ours().unwrap_or(false),
            chat_modal_id: session.chat_modal_id().unwrap_or(-1),
            chat_continue: session.chat_continue().unwrap_or(false),
            chat_page_fingerprint: session.chat_page_fingerprint().unwrap_or(0),
            // Empty texts stay: the 1-based Answer index is the posted slot.
            chat_options: chat_options.to_vec(),
            bank_open: session.bank_open().unwrap_or(false),
            in_combat: session.in_combat().unwrap_or(false),
            attacker_evidence,
            attacker,
            attack_marks: session
                .local_attack_marks()
                .and_then(AttackMarks::from_wire),
            #[cfg(test)]
            npcs: Vec::new(),
            #[cfg(test)]
            players: Vec::new(),
        }
    }

    fn pending(&self) -> bool {
        self.hold || self.ours
    }

    fn is_open(&self) -> bool {
        self.chat_modal_id != -1
    }

    fn dialog_ready(&self) -> bool {
        self.is_open() || self.chat_continue
    }

    fn options(&self) -> &[String] {
        &self.chat_options
    }
}

/// The caller's `log` hook.
const LOG: usize = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Open,
    Drive,
    Talk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    WaitOpen,
    Drive,
    WaitContinueAck,
    WaitContinueTick,
    WaitChoiceAck,
    WaitChoiceTicks,
    WaitGap,
}

/// What a step does once its log line was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    Wait,
    Done(bool),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DialogArgs {
    kind: Kind,
    #[serde(default)]
    npc: String,
    #[serde(default)]
    prefer: Vec<String>,
    /// A whole non-negative number; anything else keeps the frozen 1.5 s.
    #[serde(default)]
    gap_ms: serde_json::Value,
}

/// One frozen `openDialogue` / `driveDialog` / `talkThrough`.
pub(crate) struct Dialog {
    phase: Phase,
    kind: Kind,
    npc_name: String,
    prefer: Vec<String>,
    gap_ms: u64,
    steps: u32,
    due_tick: u64,
    ack_page: PageAcknowledgement,
    /// [`crate::compat::reach::pending_posts`] when the dialogue began.
    pending_mark: u64,
    /// A log line to write before `after`.
    log: Option<String>,
    after: Option<After>,
    reach: Option<NpcReach>,
    reach_result: Option<bool>,
    open_error: Option<String>,
    /// A chat page was observed during this dialogue, so a later closed
    /// observation is the conversation ending (or being ended), not the
    /// wait for it to open.
    chat_seen: bool,
    /// The chat closed after it was open while the player was in combat and
    /// a visible actor targeted the local player. Latched because a success
    /// decision can wait through a long authored gap after combat ends.
    combat_close_seen: bool,
    /// The local player's attack marks when this dialogue began; `None`
    /// when the host posted none.
    attack_baseline: Option<AttackMarks>,
    /// A fight is going on (`api::snapshot::AttackMarks::fight_going`).
    fight_going: bool,
}

impl Family for Dialog {
    const NAME: &'static str = "dialog";
    /// One dialogue at a time: a new one replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["log"];
    /// A begin that settles with a log line writes it in the caller's tick.
    const KICK_ON_START: bool = true;
    /// Frozen `log(...)` is not awaited.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    type Args = DialogArgs;
    type Output = bool;

    fn begin(args: DialogArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let obs = observed::with(NativeObservation::from_scene);
        if !obs.ingame || obs.pending() {
            return Begin::Done(false);
        }
        let mut dialog = Self {
            phase: Phase::Drive,
            kind: args.kind,
            npc_name: args.npc.trim().to_string(),
            prefer: args.prefer,
            gap_ms: args
                .gap_ms
                .as_u64()
                .or_else(|| {
                    args.gap_ms
                        .as_f64()
                        .filter(|n| *n >= 0.0 && n.fract() == 0.0)
                        .map(|n| n as u64)
                })
                .unwrap_or(DIALOG_GAP_MS),
            steps: 0,
            due_tick: 0,
            ack_page: PageAcknowledgement::default(),
            pending_mark: crate::compat::reach::pending_posts(),
            log: None,
            after: None,
            reach: None,
            reach_result: None,
            open_error: None,
            chat_seen: false,
            combat_close_seen: false,
            attack_baseline: obs.attack_marks,
            fight_going: AttackMarks::fight_going(false, obs.in_combat, obs.attacker),
        };
        match dialog.start(&obs, cx) {
            // A queued log line is written by the first step (the start kick).
            Step::Done(ok) if dialog.log.is_none() => Begin::Done(ok),
            _ => Begin::Run(dialog),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        if let Some(line) = self.log.take() {
            return Step::Call(Call {
                hook: LOG,
                args: vec![json!(line)],
            });
        }
        if let Some(after) = self.after.take() {
            return match after {
                After::Wait => Step::Wait,
                After::Done(ok) => Step::Done(ok),
            };
        }
        let obs = observed::with(NativeObservation::from_scene);
        if !obs.ingame
            || crate::compat::reach::pending_posts() != self.pending_mark
            || obs.pending()
        {
            if let Some(op) = self.reach.as_ref().and_then(NpcReach::release) {
                cx.emit(op);
            }
            return Step::Done(false);
        }
        let step = match self.phase {
            Phase::WaitOpen => self.wait_open(&obs, cx),
            Phase::WaitContinueAck => self.wait_continue_ack(&obs, cx),
            Phase::WaitChoiceAck => self.wait_choice_ack(&obs, cx),
            Phase::WaitContinueTick | Phase::WaitChoiceTicks => {
                if obs.tick >= self.due_tick {
                    self.phase = Phase::Drive;
                    self.drive_step(&obs, cx)
                } else {
                    Step::Wait
                }
            }
            Phase::WaitGap => self.wait_gap(&obs, cx),
            Phase::Drive => self.drive_step(&obs, cx),
        };
        match self.log.take() {
            Some(line) => Step::Call(Call {
                hook: LOG,
                args: vec![json!(line)],
            }),
            None => step,
        }
    }
}

impl Dialog {
    /// Queue `line` for the caller's `log` (when it gave one), then
    /// `after`; without a line this is `after` itself.
    fn then(&mut self, line: Option<String>, after: After, cx: &Cx<'_>) -> Step<bool> {
        if let Some(line) = line.filter(|_| cx.has(LOG)) {
            self.log = Some(line);
            self.after = Some(after);
            return Step::Wait;
        }
        match after {
            After::Wait => Step::Wait,
            After::Done(ok) => Step::Done(ok),
        }
    }

    fn start(&mut self, obs: &NativeObservation, cx: &mut Cx<'_>) -> Step<bool> {
        match self.kind {
            Kind::Drive => self.drive_step(obs, cx),
            Kind::Open | Kind::Talk => {
                if obs.dialog_ready() {
                    if self.kind == Kind::Open {
                        return Step::Done(true);
                    }
                    return self.drive_step(obs, cx);
                }
                if !crate::compat::reach_entity::npc_talkable(&self.npc_name) {
                    let line = format!("no '{}' nearby to talk to", self.npc_name);
                    return self.then(Some(line), After::Done(false), cx);
                }
                self.phase = Phase::WaitOpen;
                self.reach = Some(NpcReach::new(
                    &self.npc_name,
                    NpcReachOpts {
                        expect: TalkExpect::DialogReady,
                        expect_ms: DIALOGUE_OPEN_MS,
                        retry_after_timeout: false,
                        probe_unreachable: true,
                        skip_click_when_expected: true,
                    },
                ));
                self.reach_result = None;
                self.open_error = None;
                self.wait_open(obs, cx)
            }
        }
    }

    fn wait_open(&mut self, obs: &NativeObservation, cx: &mut Cx<'_>) -> Step<bool> {
        if let Some(line) = self.reach.as_mut().and_then(NpcReach::pop_log) {
            self.log = Some(line);
            self.after = Some(After::Wait);
            return Step::Wait;
        }
        if let Some(line) = self.open_error.take() {
            self.log = Some(line);
            self.after = Some(After::Done(false));
            return Step::Wait;
        }
        if let Some(opened) = self.reach_result.take() {
            return self.finish_open(opened, obs, cx);
        }
        if obs.dialog_ready() {
            return self.finish_open(true, obs, cx);
        }

        let Some(reach) = self.reach.as_mut() else {
            return Step::Done(false);
        };
        let status = reach.step(cx);
        match status {
            Some("done") => self.reach_result = Some(true),
            Some("retry") => {
                self.reach_result = Some(false);
                self.open_error = Some(format!("'{}' never opened a dialogue", self.npc_name));
            }
            Some("unreachable") => self.reach_result = Some(false),
            Some(_) => self.reach_result = Some(false),
            None => {}
        }
        if let Some(line) = self.reach.as_mut().and_then(NpcReach::pop_log) {
            self.log = Some(line);
            self.after = Some(After::Wait);
            return Step::Wait;
        }
        if let Some(line) = self.open_error.take() {
            self.log = Some(line);
            self.after = Some(After::Done(false));
            return Step::Wait;
        }
        if let Some(opened) = self.reach_result.take() {
            return self.finish_open(opened, obs, cx);
        }
        Step::Wait
    }

    fn finish_open(
        &mut self,
        opened: bool,
        obs: &NativeObservation,
        cx: &mut Cx<'_>,
    ) -> Step<bool> {
        if let Some(op) = self.reach.as_ref().and_then(NpcReach::release) {
            cx.emit(op);
        }
        self.reach = None;
        self.reach_result = None;
        self.open_error = None;
        if !opened || self.kind == Kind::Open {
            return Step::Done(opened);
        }
        self.phase = Phase::Drive;
        self.drive_step(obs, cx)
    }

    fn wait_continue_ack(&mut self, obs: &NativeObservation, cx: &mut Cx<'_>) -> Step<bool> {
        if self.ack_page.acknowledged(
            obs.chat_modal_id,
            obs.chat_continue,
            obs.chat_page_fingerprint,
        ) {
            self.phase = Phase::WaitContinueTick;
            self.due_tick = obs.tick.saturating_add(CONTINUE_TICKS);
            cx.clock().deadline = None;
            return Step::Wait;
        }
        if cx.clock().bound_reached() {
            return Step::Done(false);
        }
        Step::Wait
    }

    fn wait_choice_ack(&mut self, obs: &NativeObservation, cx: &mut Cx<'_>) -> Step<bool> {
        if self.ack_page.acknowledged(
            obs.chat_modal_id,
            obs.chat_continue,
            obs.chat_page_fingerprint,
        ) {
            self.phase = Phase::WaitChoiceTicks;
            self.due_tick = obs.tick.saturating_add(CHOICE_TICKS);
            cx.clock().deadline = None;
            return Step::Wait;
        }
        if cx.clock().bound_reached() {
            return Step::Done(false);
        }
        Step::Wait
    }

    /// Latch a witnessed combat close: the chat was open earlier and is now
    /// closed while the player is in combat, a visible actor targets the
    /// local player, and an attack reached the player after this dialogue
    /// began (`attack_after`). The compat contract stays the frozen bool.
    /// This only changes a would-be success to the failure value `false`.
    /// The native Quester dialogue applies the same rule
    /// (`script::quester::families::dialogue`).
    fn note_obs(&mut self, obs: &NativeObservation) {
        let landed = self.attack_after(obs);
        self.fight_going = AttackMarks::fight_going(self.fight_going, obs.in_combat, obs.attacker);
        if obs.dialog_ready() {
            self.chat_seen = true;
        } else if self.chat_seen
            && DialogueOutcome::combat_interrupted(
                obs.dialog_ready(),
                obs.in_combat,
                obs.attacker_evidence && landed,
            )
        {
            self.combat_close_seen = true;
        }
    }

    /// Whether an attack reached the local player after this dialogue began:
    /// `api::snapshot::AttackMarks::attack_landed`, the rule that the Quester
    /// shares. A closed chat with no attack is the content's own close. With
    /// no baseline or no observation the answer is `true`: the earlier rule
    /// holds.
    fn attack_after(&self, obs: &NativeObservation) -> bool {
        AttackMarks::attack_landed(
            self.attack_baseline,
            obs.attack_marks,
            self.fight_going,
            obs.attacker,
        )
    }

    /// The frozen closed-chat success, minus a witnessed combat close.
    fn closed_ok(&self, obs: &NativeObservation) -> bool {
        !obs.is_open() && !self.combat_close_seen
    }

    fn wait_gap(&mut self, obs: &NativeObservation, cx: &mut Cx<'_>) -> Step<bool> {
        self.note_obs(obs);
        if obs.dialog_ready() {
            self.phase = Phase::Drive;
            cx.clock().deadline = None;
            return self.drive_step(obs, cx);
        }
        // A bank the talk opened is its own success evidence, as before.
        if obs.bank_open {
            return Step::Done(!obs.is_open());
        }
        if cx.clock().bound_reached() {
            return Step::Done(self.closed_ok(obs));
        }
        Step::Wait
    }

    fn drive_step(&mut self, obs: &NativeObservation, cx: &mut Cx<'_>) -> Step<bool> {
        self.note_obs(obs);
        self.phase = Phase::Drive;
        if self.steps >= DRIVE_STEPS {
            return Step::Done(self.closed_ok(obs));
        }
        if !obs.dialog_ready() {
            if obs.bank_open {
                return Step::Done(true);
            }
            self.phase = Phase::WaitGap;
            cx.clock().arm(self.gap_ms);
            return if cx.clock().bound_reached() {
                Step::Done(self.closed_ok(obs))
            } else {
                Step::Wait
            };
        }
        if obs.chat_continue {
            self.steps += 1;
            self.ack_page = PageAcknowledgement::capture(
                obs.chat_modal_id,
                obs.chat_continue,
                obs.chat_page_fingerprint,
            );
            self.phase = Phase::WaitContinueAck;
            cx.clock().arm(PAGE_ACK_MS);
            cx.emit(InteractReq::ContinueDialog { component_id: None });
            return Step::Wait;
        }
        if !obs.options().is_empty() {
            let (option, line) = choose_option(obs.options(), &self.prefer);
            self.steps += 1;
            self.ack_page = PageAcknowledgement::capture(
                obs.chat_modal_id,
                obs.chat_continue,
                obs.chat_page_fingerprint,
            );
            self.phase = Phase::WaitChoiceAck;
            cx.clock().arm(PAGE_ACK_MS);
            cx.emit(InteractReq::Answer { option });
            return self.then(line, After::Wait, cx);
        }
        // Chat is up but the continue id is hidden (pause latch) and no
        // choices are posted: stay quiet one tick, never Talk-to or re-press.
        self.steps += 1;
        self.phase = Phase::WaitContinueTick;
        self.due_tick = obs.tick.saturating_add(CONTINUE_TICKS);
        cx.clock().deadline = None;
        Step::Wait
    }
}

pub(crate) fn talk_op(actions: &[Text]) -> Option<&str> {
    actions.iter().find_map(|action| {
        action
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case("talk"))
            .then_some(&**action)
    })
}

/// Frozen `pickPreferred`: the first fragment (in order) that some option
/// contains, case-insensitively; a matched empty option is no pick.
pub(crate) fn pick_preferred(options: &[String], prefer: &[String]) -> Option<usize> {
    prefer.iter().find_map(|fragment| {
        let want = fragment.to_lowercase();
        options
            .iter()
            .position(|option| option.to_lowercase().contains(&want))
            .filter(|&index| !options[index].is_empty())
    })
}
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LineRule {
    when_line: String,
    choose: String,
}

/// Frozen `pickByLine` (`primitives.ts:36-49`): the longest matching spoken
/// fragment wins, then its answer is resolved against the posted options.
pub(crate) fn pick_by_line(
    lines: &[String],
    options: &[String],
    rules: &[LineRule],
) -> Option<usize> {
    let said = flatten_spoken_lines(lines);
    if said.is_empty() {
        return None;
    }
    let mut hit: Option<(&LineRule, usize)> = None;
    for rule in rules {
        let needle = rule.when_line.to_lowercase();
        if !said.contains(&needle) {
            continue;
        }
        let length = rule.when_line.encode_utf16().count();
        if hit.as_ref().is_none_or(|(_, longest)| length > *longest) {
            hit = Some((rule, length));
        }
    }
    let (hit, _) = hit?;
    let answer = hit.choose.to_lowercase();
    options
        .iter()
        .position(|option| option.to_lowercase().contains(&answer))
}

fn flatten_spoken_lines(lines: &[String]) -> String {
    let mut flattened = String::new();
    let mut pending_space = false;
    for line in lines {
        if !flattened.is_empty() {
            pending_space = true;
        }
        let bytes = line.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            if bytes.get(offset..offset + 5).is_some_and(|tag| {
                tag[0] == b'@' && tag[4] == b'@' && tag[1..4].iter().all(u8::is_ascii_alphanumeric)
            }) {
                pending_space = true;
                offset += 5;
                continue;
            }
            let character = line[offset..]
                .chars()
                .next()
                .expect("offset remains at a UTF-8 boundary");
            if character == '|' || character.is_whitespace() {
                pending_space = true;
                offset += character.len_utf8();
                continue;
            }
            if pending_space && !flattened.is_empty() {
                flattened.push(' ');
            }
            pending_space = false;
            flattened.extend(character.to_lowercase());
            offset += character.len_utf8();
        }
    }
    flattened
}

#[cfg(test)]
mod pure_helper_tests {
    use super::*;

    #[test]
    fn pick_by_line_normalizes_tags_and_prefers_longest_fragment() {
        let lines = vec!["@dbl@Cur|tanath...".to_string()];
        let options = vec![
            "Cur.".to_string(),
            "Ar.".to_string(),
            "Bidith.".to_string(),
            "Tanath.".to_string(),
            "Gor.".to_string(),
        ];
        let rules = vec![
            LineRule {
                when_line: "ar cur".into(),
                choose: "Gor.".into(),
            },
            LineRule {
                when_line: "cur tanath".into(),
                choose: "Bidith.".into(),
            },
        ];
        assert_eq!(pick_by_line(&lines, &options, &rules), Some(2));
    }
}

fn choose_option(options: &[String], prefer: &[String]) -> (i32, Option<String>) {
    if let Some(index) = pick_preferred(options, prefer) {
        return ((index + 1) as i32, None);
    }
    let last = options.len() as i32;
    (
        last,
        Some(format!(
            "WARN: no preferred option in [{}] — taking the last",
            options.join(" | ")
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{self, AbortReason, Called, Handle, Outcome, Pending, Started, Take};

    const LOCAL_SLOT: i32 = 1;

    fn npc(name: &str, actions: &[&str], distance: i32, index: i32) -> Npc {
        Npc {
            name: name.into(),
            actions: actions.iter().map(|action| Text::from(*action)).collect(),
            distance,
            index,
            target_kind: 0,
            target_index: -1,
            animation: -1,
        }
    }

    fn player(target_kind: i32, target_index: i32) -> observed::PlayerRow {
        observed::PlayerRow {
            row: observed::SceneRow::default(),
            index: 2,
            target_kind,
            target_index,
            network_size: 0,
            network_x: 0,
            network_z: 0,
            animation: -1,
        }
    }

    fn obs(npcs: Vec<Npc>) -> NativeObservation {
        NativeObservation {
            ingame: true,
            tick: 1,
            hold: false,
            ours: false,
            chat_modal_id: -1,
            chat_continue: false,
            chat_page_fingerprint: 0,
            chat_options: Vec::new(),
            bank_open: false,
            in_combat: false,
            attacker_evidence: false,
            attacker: false,
            attack_marks: None,
            npcs,
            players: Vec::new(),
        }
    }

    /// Stand in for a decoded post carrying `obs`.
    fn post(obs: &NativeObservation) {
        observed::post(obs.tick, |post| {
            post.session(obs.ingame)
                .self_slot(LOCAL_SLOT)
                .here(observed::Tile {
                    x: 0,
                    z: 0,
                    level: 0,
                })
                .hold(obs.hold)
                .ours(obs.ours)
                .chat_modal_id(obs.chat_modal_id)
                .chat_continue(obs.chat_continue)
                .chat_page_fingerprint(obs.chat_page_fingerprint)
                .chat_options(obs.chat_options.clone())
                .bank_open(obs.bank_open)
                .in_combat(obs.in_combat)
                .local_attack_marks(obs.attack_marks.map_or(0, AttackMarks::to_wire))
                .npcs(
                    obs.npcs
                        .iter()
                        .map(|npc| observed::EntityRow {
                            index: npc.index,
                            x: 1,
                            z: 0,
                            level: 0,
                            size: 1,
                            nx: 1,
                            nz: 0,
                            name: Some(npc.name.clone()),
                            distance: npc.distance,
                            actions: npc.actions.clone(),
                            target_kind: npc.target_kind,
                            target_index: npc.target_index,
                            animation: npc.animation,
                            ..observed::EntityRow::default()
                        })
                        .collect(),
                )
                .players(obs.players.clone());
        });
    }

    #[test]
    fn talk_op_is_the_first_talk_action_and_skips_hidden() {
        assert_eq!(
            talk_op(&["Examine".into(), "Talk-to".into()]),
            Some("Talk-to")
        );
        assert_eq!(talk_op(&["Talk".into()]), Some("Talk"));
        assert_eq!(talk_op(&["hidden".into(), "Attack".into()]), None);
        assert_eq!(talk_op(&["Bank".into()]), None);
        assert_eq!(
            talk_op(&["abcéxxxx".into()]),
            None,
            "a mid-character byte index must not panic or match"
        );
        assert_eq!(talk_op(&["talké".into()]), Some("talké"));
    }

    #[test]
    fn pick_preferred_is_first_fragment_substring_then_last() {
        let opts = [
            "Hello, what are you doing out here?".into(),
            "I'd like to access my bank account, please.".into(),
        ];
        assert_eq!(pick_preferred(&opts, &["access my bank".into()]), Some(1));
        let with_empty = [
            "".into(),
            "I'd like to access my bank account, please.".into(),
        ];
        assert_eq!(
            choose_option(&with_empty, &["access my bank".into()]).0,
            2,
            "an empty earlier slot keeps the posted 1-based index"
        );
        assert_eq!(
            pick_preferred(&opts, &["".into()]),
            Some(0),
            "frozen: an empty fragment is contained by every option"
        );
        assert_eq!(
            pick_preferred(&with_empty, &["".into(), "BANK".into()]),
            Some(1),
            "a matched empty option is no pick: the next fragment decides"
        );
        let (option, log) = choose_option(&opts, &["no such".into()]);
        assert_eq!(option, 2);
        assert!(log.as_deref().unwrap().contains("taking the last"));
    }

    #[test]
    fn shared_npc_reach_finds_talkable_rows() {
        let observation = obs(vec![
            npc("Gundai", &["Talk-to"], 3, 4),
            npc("Gundai", &["Talk-to"], 1, 9),
            npc("Banker", &["Bank"], 0, 2),
        ]);
        post(&observation);
        assert!(crate::compat::reach_entity::npc_talkable("gundai"));
        assert!(!crate::compat::reach_entity::npc_talkable("Banker"));
        assert!(!crate::compat::reach_entity::npc_talkable(""));
    }

    /// No script callbacks: no `log` hook is held here.
    struct NoJs;

    impl machine::Js for NoJs {
        fn queue_len(&mut self) -> usize {
            0
        }

        fn call(
            &mut self,
            _hook: Option<&crate::materialize::callback_v8::HeldCallback>,
            _args: &[serde_json::Value],
        ) -> Called {
            panic!("no log hook is held");
        }

        fn poll(&mut self, _pending: &Pending) -> Option<Reply> {
            panic!("no log hook is held");
        }

        fn claimed(&mut self) -> bool {
            false
        }
    }

    fn start(kind: &str) -> Started {
        machine::start(
            "dialog",
            json!({ "kind": kind, "npc": "Gundai", "prefer": ["access my bank"] }),
            Vec::new(),
            0,
        )
    }

    fn running(started: Started) -> Handle {
        match started {
            Started::Running(handle) => handle,
            other => panic!("expected a running dialogue, got {other:?}"),
        }
    }

    fn tick() -> Vec<InteractReq> {
        machine::step(&mut NoJs);
        machine::merge_ops(Vec::new())
    }

    fn ops() -> Vec<InteractReq> {
        machine::merge_ops(Vec::new())
    }

    #[test]
    fn pending_and_reset_fail_closed_without_another_talk() {
        let mut observation = obs(vec![npc("Gundai", &["Talk-to"], 1, 3)]);
        observation.ours = true;
        post(&observation);
        assert_eq!(
            start("talk"),
            Started::Settled(Outcome::Done(json!(false))),
            "a pending interrupt refuses to talk"
        );
        assert!(ops().is_empty());

        observation.ours = false;
        post(&observation);
        let talk = running(start("talk"));
        assert_eq!(
            ops(),
            vec![InteractReq::Npc {
                name: "Gundai".into(),
                action: "Talk-to".into(),
                index: Some(3),
            }]
        );
        observation.ours = true;
        post(&observation);
        assert!(tick().is_empty());
        assert_eq!(
            machine::take(talk),
            Take::Settled(Outcome::Done(json!(false)))
        );

        observation.ours = false;
        post(&observation);
        let again = running(start("talk"));
        ops();
        machine::on_reset();
        assert!(tick().is_empty());
        assert_eq!(
            machine::take(again),
            Take::Settled(Outcome::Aborted(AbortReason::Reset))
        );
    }

    #[test]
    fn pause_does_not_continue_or_choose() {
        // Chat up with the continue id hidden: the drive stays quiet a tick.
        let mut observation = obs(vec![npc("Gundai", &["Talk-to"], 1, 3)]);
        observation.chat_modal_id = 968;
        post(&observation);
        let drive = running(start("drive"));
        assert!(ops().is_empty());
        machine::on_pause();
        observation.tick = 2;
        observation.chat_continue = true;
        post(&observation);
        assert!(
            tick().is_empty(),
            "a paused drive neither continues nor chooses"
        );
        machine::on_resume();
        assert_eq!(
            tick(),
            vec![InteractReq::ContinueDialog { component_id: None }]
        );
        assert_eq!(machine::take(drive), Take::Pending);
    }

    #[test]
    fn missing_continue_ack_times_out_without_re_emitting() {
        let mut observation = obs(vec![npc("Gundai", &["Talk-to"], 1, 3)]);
        observation.chat_modal_id = 968;
        observation.chat_continue = true;
        post(&observation);
        let drive = running(start("drive"));
        assert_eq!(
            ops(),
            vec![InteractReq::ContinueDialog { component_id: None }]
        );
        observation.tick = 5;
        // Same root and visible Continue: unchanged page content is no ack.
        post(&observation);
        assert!(tick().is_empty(), "a missing Continue ack does not re-emit");
        assert_eq!(machine::take(drive), Take::Pending);
        machine::tests::expire_deadlines();
        assert!(tick().is_empty());
        assert_eq!(
            machine::take(drive),
            Take::Settled(Outcome::Done(json!(false)))
        );
    }

    #[test]
    fn combat_close_requires_visible_actor_targeting_local_player() {
        // `in_combat` can be raised by self-damage or a 0-damage miss. Neither
        // case identifies an attacker without a visible actor target.
        for (in_combat, attacker, expected) in [
            (true, None, true),
            (true, Some("npc"), false),
            (true, Some("player"), false),
            (true, Some("npc-other-slot"), true),
            (true, Some("player-other-slot"), true),
            (true, Some("npc-target"), true),
            (false, None, true),
        ] {
            let mut observation = obs(vec![npc("Gundai", &["Talk-to"], 1, 3)]);
            observation.chat_modal_id = 968;
            post(&observation);
            let drive = running(start("drive"));
            assert!(ops().is_empty());
            observation.tick = 2;
            observation.chat_modal_id = -1;
            observation.in_combat = in_combat;
            match attacker {
                Some("npc") => {
                    observation.npcs[0].target_kind = PLAYER_TARGET_KIND;
                    observation.npcs[0].target_index = LOCAL_SLOT;
                }
                Some("player") => observation
                    .players
                    .push(player(PLAYER_TARGET_KIND, LOCAL_SLOT)),
                Some("npc-other-slot") => {
                    observation.npcs[0].target_kind = PLAYER_TARGET_KIND;
                    observation.npcs[0].target_index = LOCAL_SLOT + 1;
                }
                Some("player-other-slot") => observation
                    .players
                    .push(player(PLAYER_TARGET_KIND, LOCAL_SLOT + 1)),
                Some("npc-target") => {
                    observation.npcs[0].target_kind = 1;
                    observation.npcs[0].target_index = LOCAL_SLOT;
                }
                None => {}
                Some(other) => panic!("unexpected attacker type: {other}"),
            }
            post(&observation);
            assert!(tick().is_empty());
            assert_eq!(machine::take(drive), Take::Pending);
            machine::tests::expire_deadlines();
            assert!(tick().is_empty());
            assert_eq!(
                machine::take(drive),
                Take::Settled(Outcome::Done(json!(expected))),
                "closed chat with in_combat={in_combat} and attacker={attacker:?}"
            );
        }
    }

    /// Marks of a fight that ended before the dialogue began: a hit (stamp
    /// 900), an animation (serial 3), a spot animation (stamp 700) and a
    /// projectile that started at cycle 4000.
    fn fight_marks() -> AttackMarks {
        AttackMarks::new(900, 3, 700, 4000)
    }

    #[test]
    fn a_close_with_no_new_attack_mark_is_not_a_combat_close() {
        // Sir Mordred's spare script closes the chat at its end while the
        // fight's window is raised and Mordred and Morgan face the player
        // (`sir_mordred.rs2:7-27,73-77`). No hit, animation, spot animation
        // or projectile follows the dialogue's start.
        assert!(closed_dialogue_settles(fight_marks()));
    }

    #[test]
    fn a_projectile_that_landed_is_not_a_new_attack_mark() {
        assert!(closed_dialogue_settles(AttackMarks::new(900, 3, 700, 0)));
        assert!(closed_dialogue_settles(AttackMarks::new(900, 3, 700, 3000)));
    }

    #[test]
    fn a_magic_splash_closes_with_a_spot_animation_and_no_hit() {
        assert!(!closed_dialogue_settles(AttackMarks::new(
            900, 3, 1500, 4000
        )));
    }

    #[test]
    fn a_magic_miss_with_its_projectile_fails_the_dialogue() {
        assert!(!closed_dialogue_settles(AttackMarks::new(
            900, 3, 1500, 5000
        )));
    }

    #[test]
    fn a_zero_damage_melee_swing_closes_with_an_animation_and_no_hit() {
        assert!(!closed_dialogue_settles(AttackMarks::new(
            900, 4, 700, 4000
        )));
    }

    #[test]
    fn a_ranged_attack_fails_the_dialogue_before_its_hit_lands() {
        assert!(!closed_dialogue_settles(AttackMarks::new(
            900, 4, 700, 5000
        )));
    }

    #[test]
    fn a_breath_from_range_fails_the_dialogue_on_its_projectile_alone() {
        assert!(!closed_dialogue_settles(AttackMarks::new(
            900, 3, 700, 5000
        )));
    }

    #[test]
    fn a_hit_beside_an_actor_that_faces_the_player_fails_the_dialogue() {
        // A swing whose defend and attack animations are both missing
        // (`misc_people.rs2:138-152`) and the shadow spider
        // (`shadow_spider.rs2:1-20`) leave a hit and an adjacent NPC that
        // faces the player.
        assert!(!closed_dialogue_with(
            AttackMarks::new(1100, 3, 700, 4000),
            Scene::BESIDE
        ));
    }

    #[test]
    fn a_hit_while_an_actor_that_faces_the_player_animates_fails_the_dialogue() {
        // A close-range dragon breath: an NPC animation and spot animation
        // on the NPC, no mark on the player (`elvarg.rs2:68-81`).
        assert!(!closed_dialogue_with(
            AttackMarks::new(1100, 3, 700, 4000),
            Scene {
                distance: 4,
                animation: 81,
                ..Scene::BESIDE
            }
        ));
    }

    #[test]
    fn a_hit_in_a_fight_that_was_going_on_fails_the_dialogue() {
        // The NPC attacked (animation 81) as the dialogue began; at the close
        // its animation is over and it stands 4 tiles away.
        assert!(!closed_dialogue_with(
            AttackMarks::new(1100, 3, 700, 4000),
            Scene {
                distance: 4,
                at_start: Some(81),
                ..Scene::BESIDE
            }
        ));
    }

    #[test]
    fn a_window_left_raised_by_a_dead_monster_is_no_fight() {
        // The window is raised by an earlier kill and the NPC only faces the
        // player from 4 tiles: the cave's own damage is a script effect.
        assert!(closed_dialogue_with(
            AttackMarks::new(1100, 3, 700, 4000),
            Scene {
                distance: 4,
                at_start: Some(-1),
                ..Scene::BESIDE
            }
        ));
    }

    #[test]
    fn a_hit_with_no_actor_beside_or_animating_is_a_script_effect() {
        // `damage_self` (`damage.rs2:1-12`): the desert heat, a failed
        // search, a guard's cuff; and a poison tick (`poison.rs2:32-40`). An
        // actor that faces the player from afar plays nothing.
        assert!(closed_dialogue_with(
            AttackMarks::new(1100, 3, 700, 4000),
            Scene {
                distance: 4,
                ..Scene::BESIDE
            }
        ));
    }
    /// What the scene shows at the close of a drive dialogue.
    #[derive(Clone, Copy)]
    struct Scene {
        /// Distance of the NPC that faces the local player.
        distance: i32,
        /// That NPC's primary animation id, -1 for none.
        animation: i32,
        /// `Some(animation)`: the health-bar window was raised and the NPC
        /// faced the player, playing `animation`, when the dialogue began.
        at_start: Option<i32>,
    }

    impl Scene {
        /// An NPC that faces the player from the next tile and plays nothing,
        /// with no fight going on.
        const BESIDE: Self = Self {
            distance: 1,
            animation: -1,
            at_start: None,
        };
    }

    /// Begin a drive dialogue with its chat open and the fight's marks in
    /// view, then close the chat while the health-bar window is raised and
    /// an NPC targets the local player, with `marks` at the close. Report
    /// the dialogue's settled bool.
    fn closed_dialogue_with(marks: AttackMarks, scene: Scene) -> bool {
        let mut observation = obs(vec![npc("Gundai", &["Talk-to"], scene.distance, 3)]);
        observation.chat_modal_id = 968;
        if let Some(animation) = scene.at_start {
            // The window is raised and the NPC faces the player from the start.
            observation.in_combat = true;
            observation.npcs[0].target_kind = PLAYER_TARGET_KIND;
            observation.npcs[0].target_index = LOCAL_SLOT;
            observation.npcs[0].animation = animation;
        }
        observation.attack_marks = Some(fight_marks());
        post(&observation);
        let drive = running(start("drive"));
        assert!(ops().is_empty());
        observation.tick = 2;
        observation.chat_modal_id = -1;
        observation.in_combat = true;
        observation.npcs[0].target_kind = PLAYER_TARGET_KIND;
        observation.npcs[0].target_index = LOCAL_SLOT;
        observation.npcs[0].animation = scene.animation;
        observation.attack_marks = Some(marks);
        post(&observation);
        assert!(tick().is_empty());
        assert_eq!(machine::take(drive), Take::Pending);
        machine::tests::expire_deadlines();
        assert!(tick().is_empty());
        match machine::take(drive) {
            Take::Settled(Outcome::Done(settled)) => settled
                .as_bool()
                .unwrap_or_else(|| panic!("dialog settled with {settled}")),
            other => panic!("dialog did not settle: {other:?}"),
        }
    }

    fn closed_dialogue_settles(marks: AttackMarks) -> bool {
        closed_dialogue_with(marks, Scene::BESIDE)
    }

    #[test]
    fn a_dialogue_with_no_attack_marks_posted_keeps_the_earlier_rule() {
        let mut observation = obs(vec![npc("Gundai", &["Talk-to"], 1, 3)]);
        observation.chat_modal_id = 968;
        post(&observation);
        let drive = running(start("drive"));
        observation.tick = 2;
        observation.chat_modal_id = -1;
        observation.in_combat = true;
        observation.npcs[0].target_kind = PLAYER_TARGET_KIND;
        observation.npcs[0].target_index = LOCAL_SLOT;
        post(&observation);
        assert!(tick().is_empty());
        assert_eq!(machine::take(drive), Take::Pending);
        machine::tests::expire_deadlines();
        assert!(tick().is_empty());
        assert_eq!(
            machine::take(drive),
            Take::Settled(Outcome::Done(json!(false)))
        );
    }

    #[test]
    fn caller_gap_ms_controls_quiet_wait() {
        let observation = obs(Vec::new());
        post(&observation);
        assert_eq!(
            machine::start(
                "dialog",
                json!({ "kind": "drive", "gapMs": 0 }),
                Vec::new(),
                0,
            ),
            Started::Settled(Outcome::Done(json!(true)))
        );

        let drive = running(machine::start(
            "dialog",
            json!({ "kind": "drive", "gapMs": 12_000 }),
            Vec::new(),
            0,
        ));
        assert_eq!(machine::take(drive), Take::Pending);
        machine::tests::expire_deadlines();
        assert!(tick().is_empty());
        assert_eq!(
            machine::take(drive),
            Take::Settled(Outcome::Done(json!(true)))
        );
    }
}
