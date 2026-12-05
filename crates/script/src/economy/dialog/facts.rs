//! The posted facts the dialogue drive decides from: the chat page, the
//! session's pending interrupts and the attackers of the local player.

use crate::economy::scene::{Pages, Scene};
use crate::quester::families::dialogue::PageAcknowledgement;
use api::snapshot::{AttackActor, AttackMarks};
use std::ops::ControlFlow;

/// The posted scene wire value for a player target.
const PLAYER_TARGET_KIND: i32 = 2;

fn targets_local_player(target_kind: i32, target_index: i32, self_slot: i32) -> bool {
    self_slot >= 0 && target_kind == PLAYER_TARGET_KIND && target_index == self_slot
}

/// One visible actor's facts the attack rules read.
#[derive(Clone, Copy)]
struct Actor {
    target_kind: i32,
    target_index: i32,
    animation: i32,
    distance: i32,
    size: i32,
}

/// Which visible actors target the local player's slot, and which attack
/// it.
#[derive(Default)]
struct Attackers {
    evidence: bool,
    attacker: bool,
}

impl Attackers {
    /// The dialog does not follow which NPC it talks to, so no actor is the
    /// partner: a partner beside the player counts as an attacker here, as
    /// every facing actor did before the shared rule.
    fn note(&mut self, actor: Actor, self_slot: i32) {
        let targets = targets_local_player(actor.target_kind, actor.target_index, self_slot);
        self.evidence |= targets;
        self.attacker |= AttackActor {
            targets_local_player: targets,
            animation: actor.animation,
            distance: actor.distance,
            size: actor.size,
            partner: false,
        }
        .attacks();
    }

    fn read(pages: &dyn Pages, self_slot: i32) -> Self {
        let mut seen = Self::default();
        if self_slot < 0 {
            return seen;
        }
        pages.for_each_npc(&mut |npc| {
            seen.note(
                Actor {
                    target_kind: npc.target_kind,
                    target_index: npc.target_index,
                    animation: npc.animation,
                    distance: npc.distance,
                    size: npc.size,
                },
                self_slot,
            );
            ControlFlow::Continue(())
        });
        pages.for_each_player(&mut |player| {
            seen.note(
                Actor {
                    target_kind: player.target_kind,
                    target_index: player.target_index,
                    animation: player.animation,
                    distance: player.distance,
                    size: 1,
                },
                self_slot,
            );
            ControlFlow::Continue(())
        });
        seen
    }
}

/// The posted facts the drive decides from. A logout forgets the session:
/// only pages posted since login count. The tick is always the last
/// posted one.
pub(super) struct Facts {
    pub(super) ingame: bool,
    pub(super) tick: u64,
    hold: bool,
    ours: bool,
    pub(super) chat_modal_id: i32,
    pub(super) chat_continue: bool,
    pub(super) chat_page_fingerprint: u64,
    /// Whether the chat box posts any option (empty texts included: the
    /// 1-based Answer index is the posted slot).
    pub(super) has_options: bool,
    pub(super) bank_open: bool,
    /// The local player's combat cycle. Self-damage can raise this without
    /// identifying an attacker.
    pub(super) in_combat: bool,
    /// A visible NPC or player targets the local player's slot.
    pub(super) attacker_evidence: bool,
    /// A visible NPC or player attacks the local player
    /// (`api::snapshot::AttackActor::attacks`).
    pub(super) attacker: bool,
    /// The local player's attack marks as posted; `None` when absent.
    pub(super) attack_marks: Option<AttackMarks>,
}

/// Whether the chat box posts any option.
fn has_options(pages: &dyn Pages) -> bool {
    let mut any = false;
    pages.for_each_chat_option(&mut |_| {
        any = true;
        ControlFlow::Break(())
    });
    any
}

/// The chat page: its modal (`-1` none), Continue and host fingerprint.
fn chat_page(pages: &dyn Pages) -> (i32, bool, u64) {
    (
        pages.chat_modal_id().unwrap_or(-1),
        pages.chat_continue().unwrap_or(false),
        pages.chat_page_fingerprint().unwrap_or(0),
    )
}

impl Facts {
    pub(super) fn read(scene: &dyn Scene) -> Self {
        let pages = scene.since_login();
        let attackers = Attackers::read(pages, pages.self_slot().unwrap_or(-1));
        let (chat_modal_id, chat_continue, chat_page_fingerprint) = chat_page(pages);
        Self {
            ingame: pages.ingame().unwrap_or(false),
            tick: scene.tick().unwrap_or(0),
            hold: pages.hold().unwrap_or(false),
            ours: pages.ours().unwrap_or(false),
            chat_modal_id,
            chat_continue,
            chat_page_fingerprint,
            has_options: has_options(pages),
            bank_open: pages.bank_open().unwrap_or(false),
            in_combat: pages.in_combat().unwrap_or(false),
            attacker_evidence: attackers.evidence,
            attacker: attackers.attacker,
            attack_marks: pages.local_attack_marks().and_then(AttackMarks::from_wire),
        }
    }

    /// A pending hold or interrupt the script owns.
    pub(super) fn pending(&self) -> bool {
        self.hold || self.ours
    }

    pub(super) fn is_open(&self) -> bool {
        self.chat_modal_id != -1
    }

    pub(super) fn dialog_ready(&self) -> bool {
        self.is_open() || self.chat_continue
    }

    /// This chat page, for its acknowledgement.
    pub(super) fn page(&self) -> PageAcknowledgement {
        PageAcknowledgement::capture(
            self.chat_modal_id,
            self.chat_continue,
            self.chat_page_fingerprint,
        )
    }
}
