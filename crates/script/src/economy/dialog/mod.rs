//! The chat-dialogue drive for `openDialogue` / `driveDialog` /
//! `talkThrough`.
//!
//! JavaScript passes the NPC name, preferred fragments, optional gap and the
//! caller's `log`, and awaits the bool. Matching, the 120-step cap,
//! open/gap bounds, continue-vs-choice, pause-latch quiet, pending abort,
//! the frozen log lines and completion stay here. Game actions reuse the
//! existing FlatBuffer `npc` / `continue` / `answer` verbs. The shared
//! pacing and option picks are [`crate::task::dialog`]'s, the posted facts
//! [`facts`]'s.

mod facts;

use super::scene::Pages;
use super::{with_scene, Host, Poll};
use crate::dialogue_outcome::{CombatSignal, DialogueOutcome};
use crate::interact::InteractReq;
use crate::quester::families::dialogue::PageAcknowledgement;
use crate::task::dialog::{pick_preferred, CHOICE_TICKS, CONTINUE_TICKS, PAGE_ACK_MS};
use crate::task::{Start, Tick};
use crate::travel::NpcLeg;
use api::snapshot::{AttackEvidence, AttackMarks, CombatWitness};
use facts::Facts;
use serde::Deserialize;
use serde_json::{json, Value};

/// Frozen page-turn quiet. A scene that walks an NPC about wants its caller
/// to name more via `gapMs`.
pub const DIALOG_GAP_MS: u64 = 1_500;
/// Frozen `openDialogue` wait for the first chat page.
pub const DIALOGUE_OPEN_MS: u64 = 8_000;
/// Frozen drive loop bound (`for (let i = 0; i < 120; i++)`).
pub const DRIVE_STEPS: u32 = 120;

/// The caller's `log` hook.
pub const LOG: usize = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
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

impl After {
    fn poll(self) -> Poll<bool> {
        match self {
            Self::Wait => Tick::Wait,
            Self::Done(ok) => Tick::Done(ok),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogArgs {
    kind: Kind,
    #[serde(default)]
    npc: String,
    #[serde(default)]
    prefer: Vec<String>,
    /// A whole non-negative number; anything else keeps the frozen 1.5 s.
    #[serde(default)]
    gap_ms: Value,
}

/// A whole non-negative `gapMs`, else the frozen 1.5 s.
fn gap_ms(value: &Value) -> u64 {
    if let Some(ms) = value.as_u64() {
        return ms;
    }
    match value.as_f64() {
        Some(ms) if ms >= 0.0 && ms.fract() == 0.0 => ms as u64,
        _ => DIALOG_GAP_MS,
    }
}

/// One frozen `openDialogue` / `driveDialog` / `talkThrough`.
pub struct Dialog {
    phase: Phase,
    kind: Kind,
    npc_name: String,
    prefer: Vec<String>,
    gap_ms: u64,
    steps: u32,
    due_tick: u64,
    ack_page: PageAcknowledgement,
    /// The host's interrupt count when the dialogue began.
    pending_mark: u64,
    /// A log line to write before `after`.
    log: Option<String>,
    after: Option<After>,
    reach: Option<Box<dyn NpcLeg>>,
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

/// The queued log line as the `log` hook call.
fn log_call(line: String) -> Poll<bool> {
    Tick::call(LOG, vec![json!(line)])
}

impl Dialog {
    pub fn begin(args: DialogArgs, host: &mut dyn Host) -> Start<Self, bool> {
        let facts = with_scene(host, Facts::read);
        if !facts.ingame || facts.pending() {
            return Start::Done(false);
        }
        let mut dialog = Self {
            phase: Phase::Drive,
            kind: args.kind,
            npc_name: args.npc.trim().to_string(),
            prefer: args.prefer,
            gap_ms: gap_ms(&args.gap_ms),
            steps: 0,
            due_tick: 0,
            ack_page: PageAcknowledgement::default(),
            pending_mark: host.pending_posts(),
            log: None,
            after: None,
            reach: None,
            reach_result: None,
            open_error: None,
            chat_seen: false,
            combat_close_seen: false,
            attack_baseline: facts.attack_marks,
            fight_going: AttackMarks::fight_going(
                false,
                CombatWitness {
                    in_combat: facts.in_combat,
                    attacker: facts.attacker,
                },
            ),
        };
        match dialog.start(&facts, host) {
            Tick::Done(ok) if dialog.log.is_none() => Start::Done(ok),
            _ => Start::Run(dialog),
        }
    }

    /// A queued log line is written first (the start kick writes the one a
    /// begin queued), then what it was queued before.
    pub fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        if let Some(line) = self.log.take() {
            return log_call(line);
        }
        if let Some(after) = self.after.take() {
            return after.poll();
        }
        let facts = with_scene(host, Facts::read);
        if !facts.ingame || host.pending_posts() != self.pending_mark || facts.pending() {
            if let Some(op) = self.reach.as_ref().and_then(|reach| reach.release()) {
                host.emit(op);
            }
            return Tick::Done(false);
        }
        let step = self.phase_step(&facts, host);
        self.log.take().map_or(step, log_call)
    }

    fn phase_step(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        match self.phase {
            Phase::WaitOpen => self.wait_open(facts, host),
            Phase::WaitContinueAck => {
                self.wait_ack(facts, Phase::WaitContinueTick, CONTINUE_TICKS, host)
            }
            Phase::WaitChoiceAck => {
                self.wait_ack(facts, Phase::WaitChoiceTicks, CHOICE_TICKS, host)
            }
            Phase::WaitContinueTick | Phase::WaitChoiceTicks if facts.tick >= self.due_tick => {
                self.phase = Phase::Drive;
                self.drive_step(facts, host)
            }
            Phase::WaitContinueTick | Phase::WaitChoiceTicks => Tick::Wait,
            Phase::WaitGap => self.wait_gap(facts, host),
            Phase::Drive => self.drive_step(facts, host),
        }
    }

    /// Queue `line` for the caller's `log` (when it gave one), then
    /// `after`; without a line this is `after` itself.
    fn then(&mut self, line: Option<String>, after: After, host: &dyn Host) -> Poll<bool> {
        if let Some(line) = line.filter(|_| host.has(LOG)) {
            self.log = Some(line);
            self.after = Some(after);
            return Tick::Wait;
        }
        after.poll()
    }

    /// Queue `line` and `after` unconditionally (the reach's own lines).
    fn queue(&mut self, line: String, after: After) -> Poll<bool> {
        self.log = Some(line);
        self.after = Some(after);
        Tick::Wait
    }

    fn start(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        if self.kind == Kind::Drive {
            return self.drive_step(facts, host);
        }
        if facts.dialog_ready() {
            return if self.kind == Kind::Open {
                Tick::Done(true)
            } else {
                self.drive_step(facts, host)
            };
        }
        if !host.npc_talkable(&self.npc_name) {
            let line = format!("no '{}' nearby to talk to", self.npc_name);
            return self.then(Some(line), After::Done(false), host);
        }
        self.phase = Phase::WaitOpen;
        self.reach = Some(host.open_dialogue(&self.npc_name));
        self.reach_result = None;
        self.open_error = None;
        self.wait_open(facts, host)
    }

    /// The reach's next line, its open error, or its result, in that order.
    fn reach_news(&mut self, facts: &Facts, host: &mut dyn Host) -> Option<Poll<bool>> {
        if let Some(line) = self.reach.as_mut().and_then(|reach| reach.pop_log()) {
            return Some(self.queue(line, After::Wait));
        }
        if let Some(line) = self.open_error.take() {
            return Some(self.queue(line, After::Done(false)));
        }
        self.reach_result
            .take()
            .map(|opened| self.finish_open(opened, facts, host))
    }

    fn wait_open(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        if let Some(poll) = self.reach_news(facts, host) {
            return poll;
        }
        if facts.dialog_ready() {
            return self.finish_open(true, facts, host);
        }
        let Some(reach) = self.reach.as_mut() else {
            return Tick::Done(false);
        };
        match host.step_npc_leg(reach.as_mut()) {
            Some("done") => self.reach_result = Some(true),
            Some("retry") => {
                self.reach_result = Some(false);
                self.open_error = Some(format!("'{}' never opened a dialogue", self.npc_name));
            }
            Some(_) => self.reach_result = Some(false),
            None => {}
        }
        self.reach_news(facts, host).unwrap_or(Tick::Wait)
    }

    fn finish_open(&mut self, opened: bool, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        if let Some(op) = self.reach.as_ref().and_then(|reach| reach.release()) {
            host.emit(op);
        }
        self.reach = None;
        self.reach_result = None;
        self.open_error = None;
        if !opened || self.kind == Kind::Open {
            return Tick::Done(opened);
        }
        self.phase = Phase::Drive;
        self.drive_step(facts, host)
    }

    /// Wait for the page to acknowledge the continue or the choice, then
    /// its frozen tick delay.
    fn wait_ack(
        &mut self,
        facts: &Facts,
        then: Phase,
        ticks: u64,
        host: &mut dyn Host,
    ) -> Poll<bool> {
        let acked = self.ack_page.acknowledged(
            facts.chat_modal_id,
            facts.chat_continue,
            facts.chat_page_fingerprint,
        );
        if acked {
            self.phase = then;
            self.due_tick = facts.tick.saturating_add(ticks);
            host.clock().deadline = None;
            return Tick::Wait;
        }
        if host.clock().bound_reached() {
            return Tick::Done(false);
        }
        Tick::Wait
    }

    /// Latch a witnessed combat close: the chat was open earlier and is now
    /// closed while the player is in combat, a visible actor targets the
    /// local player, and an attack reached the player after this dialogue
    /// began (`attack_after`). The compat contract stays the frozen bool.
    /// This only changes a would-be success to the failure value `false`.
    /// The native Quester dialogue applies the same rule
    /// (`crate::quester::families::dialogue`).
    fn note_facts(&mut self, facts: &Facts) {
        let landed = self.attack_after(facts);
        self.fight_going = AttackMarks::fight_going(
            self.fight_going,
            CombatWitness {
                in_combat: facts.in_combat,
                attacker: facts.attacker,
            },
        );
        if facts.dialog_ready() {
            self.chat_seen = true;
        } else if self.chat_seen
            && DialogueOutcome::combat_interrupted(CombatSignal {
                chat_open: facts.dialog_ready(),
                in_combat: facts.in_combat,
                attacker_evidence: facts.attacker_evidence && landed,
            })
        {
            self.combat_close_seen = true;
        }
    }

    /// Whether an attack reached the local player after this dialogue began:
    /// `api::snapshot::AttackMarks::attack_landed`, the rule that the Quester
    /// shares. A closed chat with no attack is the content's own close. With
    /// no baseline or no observation the answer is `true`: the earlier rule
    /// holds.
    fn attack_after(&self, facts: &Facts) -> bool {
        AttackMarks::attack_landed(
            self.attack_baseline,
            facts.attack_marks,
            AttackEvidence {
                fight_going: self.fight_going,
                attacker: facts.attacker,
            },
        )
    }

    /// The frozen closed-chat success, minus a witnessed combat close.
    fn closed_ok(&self, facts: &Facts) -> bool {
        !facts.is_open() && !self.combat_close_seen
    }

    /// The gap after a closed page. A bank the talk opened is its own
    /// success evidence, as before.
    fn wait_gap(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        self.note_facts(facts);
        if facts.dialog_ready() {
            self.phase = Phase::Drive;
            host.clock().deadline = None;
            return self.drive_step(facts, host);
        }
        if facts.bank_open {
            return Tick::Done(!facts.is_open());
        }
        if host.clock().bound_reached() {
            return Tick::Done(self.closed_ok(facts));
        }
        Tick::Wait
    }

    fn drive_step(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        self.note_facts(facts);
        self.phase = Phase::Drive;
        if self.steps >= DRIVE_STEPS {
            return Tick::Done(self.closed_ok(facts));
        }
        if !facts.dialog_ready() {
            return self.closed_page(facts, host);
        }
        self.steps += 1;
        if facts.chat_continue {
            return self.press(
                facts,
                Phase::WaitContinueAck,
                InteractReq::ContinueDialog { component_id: None },
                host,
            );
        }
        if facts.has_options {
            let (option, line) = with_scene(host, |scene| {
                choose_option(scene.since_login(), &self.prefer)
            });
            self.press(
                facts,
                Phase::WaitChoiceAck,
                InteractReq::Answer { option },
                host,
            );
            return self.then(line, After::Wait, host);
        }
        self.quiet(facts, host)
    }

    /// No page is up: a bank the talk opened ends it, else the gap wait.
    fn closed_page(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        if facts.bank_open {
            return Tick::Done(true);
        }
        self.phase = Phase::WaitGap;
        host.clock().arm(self.gap_ms);
        if host.clock().bound_reached() {
            Tick::Done(self.closed_ok(facts))
        } else {
            Tick::Wait
        }
    }

    /// Press `op` on this page and wait for its acknowledgement.
    fn press(
        &mut self,
        facts: &Facts,
        wait: Phase,
        op: InteractReq,
        host: &mut dyn Host,
    ) -> Poll<bool> {
        self.ack_page = facts.page();
        self.phase = wait;
        host.clock().arm(PAGE_ACK_MS);
        host.emit(op);
        Tick::Wait
    }

    /// Chat is up but the continue id is hidden (pause latch) and no
    /// choices are posted: stay quiet one tick, never Talk-to or re-press.
    fn quiet(&mut self, facts: &Facts, host: &mut dyn Host) -> Poll<bool> {
        self.phase = Phase::WaitContinueTick;
        self.due_tick = facts.tick.saturating_add(CONTINUE_TICKS);
        host.clock().deadline = None;
        Tick::Wait
    }
}

/// The preferred option (1-based), else the last with a warning line.
fn choose_option(pages: &dyn Pages, prefer: &[String]) -> (i32, Option<String>) {
    let options = pages.chat_options();
    if let Some(index) = pick_preferred(&options, prefer) {
        return ((index + 1) as i32, None);
    }
    let line = format!(
        "WARN: no preferred option in [{}] — taking the last",
        options.join(" | ")
    );
    (options.len() as i32, Some(line))
}
