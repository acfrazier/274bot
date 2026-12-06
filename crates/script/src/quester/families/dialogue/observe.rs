//! Chat and main-window observation for the dialogue driver.

use super::*;

#[derive(Debug, Clone, Copy)]
pub struct OwnedChatPage<'a> {
    pub root: i32,
    pub continue_component_id: i32,
    pub texts: &'a [String],
    pub options: &'a [api::snapshot::ChatOptionView],
    pub fingerprint: u64,
    pub tick: u64,
}

pub(in crate::quester::families) struct ChatObs<'a> {
    pub(super) open: bool,
    pub(super) ready: bool,
    pub(super) r#continue: bool,
    pub(super) continue_component_id: i32,
    pub(super) modal: i32,
    pub(super) tick: u64,
    pub(super) options: &'a [api::snapshot::ChatOptionView],
    pub(super) texts: &'a [String],
    pub(super) in_combat: bool,
    pub(super) attacker_evidence: bool,
}
// 56 B measured on 0cd550dfa (+8 B headroom): borrowed poll observations.
const _: () = assert!(std::mem::size_of::<ChatObs<'static>>() <= 64);

impl ChatObs<'_> {
    // A newer snapshot is not an acknowledgement; the page must change. Fingerprinting avoids
    // copying each page.
    pub(super) fn page_fingerprint(&self) -> u64 {
        chat_page_fingerprint(
            self.texts,
            self.options
                .iter()
                .map(|option| (option.component_id, option.text.as_str())),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::families) enum MainKind {
    Closed,
    Scroll,
    Book,
    Unsupported,
}

pub(in crate::quester::families) struct MainObs<'a> {
    pub(super) root: i32,
    pub(super) kind: MainKind,
    pub(super) ids: Option<api::game_data::DialogueUiIds>,
    pub(super) widgets: Option<&'a [WidgetView]>,
    pub(super) texts: &'a [String],
    pub(super) tick: u64,
    pub(super) in_combat: bool,
    pub(super) attacker_evidence: bool,
}
// 80 B measured on 0cd550dfa (+16 B headroom): borrowed Main-surface observations.
const _: () = assert!(std::mem::size_of::<MainObs<'static>>() <= 96);

impl MainObs<'_> {
    pub(super) fn open(&self) -> bool {
        self.root != -1
    }

    pub(super) fn component(&self, component_id: i32) -> Option<&WidgetView> {
        let mut matches = self.widgets?.iter().filter(|widget| {
            widget.root == WidgetRoot::Main
                && widget.root_component_id == self.root
                && widget.component_id == component_id
        });
        let component = matches.next()?;
        matches.next().is_none().then_some(component)
    }

    pub(super) fn server_button(&self, component_id: i32) -> Option<&WidgetView> {
        self.component(component_id)
            .filter(|widget| !widget.hidden && widget.client_code <= 0)
    }

    pub(super) fn book_forward_visible(&self) -> Option<bool> {
        let marker_id = self.ids?.book_forward_marker;
        self.component(marker_id).map(|marker| !marker.hidden)
    }

    pub(super) fn page_fingerprint(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        self.root.hash(&mut hash);
        self.texts.hash(&mut hash);
        if let Some(widgets) = self.widgets {
            for widget in widgets.iter().filter(|widget| {
                widget.root == WidgetRoot::Main && widget.root_component_id == self.root
            }) {
                widget.component_id.hash(&mut hash);
                widget.parent_id.hash(&mut hash);
                widget.type_.hash(&mut hash);
                widget.button_type.hash(&mut hash);
                widget.client_code.hash(&mut hash);
                widget.hidden.hash(&mut hash);
                widget.text.hash(&mut hash);
                widget.alternate_text.hash(&mut hash);
                widget.button_text.hash(&mut hash);
                widget.actions.hash(&mut hash);
            }
        }
        hash.finish()
    }
}

pub(in crate::quester::families) fn selected_dialogue_ui(
    cx: &ActionContext<'_>,
) -> Option<api::game_data::DialogueUiIds> {
    let data = api::game_data::for_revision(cx.revision()).ok()?;
    data.dialogue_ui().copied()
}

pub(in crate::quester::families) fn chat_page_open(root: i32, continue_component_id: i32) -> bool {
    root != -1 || continue_component_id >= 0
}

/// Operation adoption covers dialogue chat and selected documents, not production menus.
pub(crate) fn page_open(cx: &ActionContext<'_>) -> bool {
    let snapshot = cx.snapshot();
    let production_menu = snapshot
        .make_products()
        .is_some_and(|products| !products.value.is_empty());
    (!production_menu
        && snapshot
            .chat_modal()
            .is_some_and(|chat| chat_page_open(chat.value.root, chat.value.continue_component_id)))
        || observe_main(cx, selected_dialogue_ui(cx))
            .is_some_and(|main| matches!(main.kind, MainKind::Scroll | MainKind::Book))
}

/// The attack marks of the local player (`api::snapshot::AttackMarks`).
pub(in crate::quester::families) fn local_attack_marks(
    cx: &ActionContext<'_>,
) -> Option<api::snapshot::AttackMarks> {
    cx.snapshot().local_attack_marks().map(|marks| marks.value)
}

/// Whether the local health-bar window is raised.
pub(in crate::quester::families) fn local_in_combat(cx: &ActionContext<'_>) -> bool {
    cx.snapshot()
        .in_combat()
        .is_some_and(|combat| combat.value.in_combat)
}

/// Whether an attack landed after `baseline` (`AttackMarks::attack_landed`), the one rule the
/// compat dialog shares; `fight_going` and `attacker` are its other facts.
pub(in crate::quester::families) fn attack_after(
    cx: &ActionContext<'_>,
    baseline: Option<api::snapshot::AttackMarks>,
    fight_going: bool,
    attacker: bool,
) -> bool {
    api::snapshot::AttackMarks::attack_landed(
        baseline,
        local_attack_marks(cx),
        fight_going,
        attacker,
    )
}

/// The local player as the target that an attacker's `target` names.
pub(in crate::quester::families) fn local_target(
    cx: &ActionContext<'_>,
) -> Option<api::snapshot::ActorTargetView> {
    cx.snapshot()
        .local_player()
        .map(|player| api::snapshot::ActorTargetView {
            kind: api::snapshot::ActorKind::Player,
            index: player.value.player.index,
        })
}

/// What the attack rule reads from `npc`: `partner` is the index of the NPC
/// that this dialogue talks to, -1 for none.
pub(in crate::quester::families) fn npc_actor(
    npc: &api::snapshot::NpcView,
    local: api::snapshot::ActorTargetView,
    partner: i32,
) -> api::snapshot::AttackActor {
    api::snapshot::AttackActor {
        targets_local_player: npc.target == Some(local),
        animation: npc.animation,
        distance: npc.distance,
        size: npc.size,
        partner: i32::try_from(npc.index).is_ok_and(|index| index == partner),
    }
}

/// Whether a visible NPC or other player attacks the local player
/// (`api::snapshot::AttackActor::attacks`). Allocation-free.
pub(in crate::quester::families) fn attacker_visible(cx: &ActionContext<'_>, partner: i32) -> bool {
    let Some(local) = local_target(cx) else {
        return false;
    };
    let snapshot = cx.snapshot();
    snapshot.npcs().is_some_and(|npcs| {
        npcs.value
            .iter()
            .any(|npc| npc_actor(npc, local, partner).attacks())
    }) || snapshot.players().is_some_and(|players| {
        players.value.iter().any(|player| {
            player.index != local.index
                && api::snapshot::AttackActor {
                    targets_local_player: player.actor.target == Some(local),
                    animation: player.actor.animation,
                    distance: player.actor.distance,
                    size: 1,
                    partner: false,
                }
                .attacks()
        })
    })
}

/// An observed tick stored as 4 B for equality checks; 2^32 ticks is ~80 years at 600 ms.
pub(in crate::quester::families) fn tick_stamp(tick: u64) -> u32 {
    u32::try_from(tick).unwrap_or(u32::MAX)
}

pub(in crate::quester::families) fn combat_attacker_evidence(cx: &ActionContext<'_>) -> bool {
    let snapshot = cx.snapshot();
    // The slot-owned local target is only a face entity, not a hit source, and can be stale after
    // a teleport; it counts only while the actor it names is in the rebuilt scene.
    let slot_target = snapshot.in_combat().is_some_and(|combat| {
        combat.value.target.is_some_and(|target| match target.kind {
            api::snapshot::ActorKind::Npc => snapshot
                .npcs()
                .is_none_or(|npcs| npcs.value.iter().any(|npc| npc.index == target.index)),
            api::snapshot::ActorKind::Player => snapshot.players().is_none_or(|players| {
                players
                    .value
                    .iter()
                    .any(|player| player.index == target.index)
            }),
        })
    });
    let Some(local_index) = snapshot
        .local_player()
        .map(|player| player.value.player.index)
    else {
        return slot_target;
    };
    let local_target = api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Player,
        index: local_index,
    };
    slot_target
        || snapshot.npcs().is_some_and(|npcs| {
            npcs.value
                .iter()
                .any(|npc| npc.target == Some(local_target))
        })
        || snapshot.players().is_some_and(|players| {
            players.value.iter().any(|player| {
                player.index != local_index && player.actor.target == Some(local_target)
            })
        })
}

pub(in crate::quester::families) fn observe<'a>(cx: &ActionContext<'a>) -> Option<ChatObs<'a>> {
    let chat = cx.snapshot.chat_modal()?;
    let modal = chat.value.root;
    let continue_component_id = chat.value.continue_component_id;
    let r#continue = continue_component_id >= 0;
    let open = modal != -1;
    Some(ChatObs {
        open,
        ready: chat_page_open(modal, continue_component_id),
        r#continue,
        continue_component_id,
        modal,
        tick: cx.evidence().tick,
        options: chat.value.options,
        texts: chat.value.texts,
        in_combat: cx
            .snapshot()
            .in_combat()
            .is_some_and(|combat| combat.value.in_combat),
        attacker_evidence: combat_attacker_evidence(cx),
    })
}

/// Whether `root` is a main document treated as a scroll in this revision; never guessed from
/// another revision.
pub(in crate::quester::families) fn is_scroll_root(
    root: i32,
    ids: api::game_data::DialogueUiIds,
) -> bool {
    root == ids.scroll_root || root == ids.quest_scroll_root || ids.chapter_root == Some(root)
}

pub(in crate::quester::families) fn observe_main<'a>(
    cx: &ActionContext<'a>,
    selected_ui: Option<api::game_data::DialogueUiIds>,
) -> Option<MainObs<'a>> {
    let main = cx.snapshot.main_modal()?;
    let root = main.value.root;
    let ids = (root != -1).then_some(selected_ui).flatten();
    let kind = if root == -1 {
        MainKind::Closed
    } else if let Some(ids) = ids {
        if is_scroll_root(root, ids) {
            MainKind::Scroll
        } else if root == ids.book_root {
            MainKind::Book
        } else {
            MainKind::Unsupported
        }
    } else {
        MainKind::Unsupported
    };
    Some(MainObs {
        root,
        kind,
        ids,
        widgets: cx.snapshot.widgets().map(|widgets| widgets.value),
        texts: cx.snapshot.main_modal_texts()?.value,
        tick: cx.evidence().tick,
        in_combat: cx
            .snapshot()
            .in_combat()
            .is_some_and(|combat| combat.value.in_combat),
        attacker_evidence: combat_attacker_evidence(cx),
    })
}
