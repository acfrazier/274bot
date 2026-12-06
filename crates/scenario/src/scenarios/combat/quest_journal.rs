use super::*;
/// A quest prerequisite the fixture completes through the **native** debug
/// quest-journal command `~quest` (`_test/scripts/cheats/cheat_quest.rs2`
/// `@debug_quests`): "Select Individual Quest." → the quest's row on the
/// paginated `p_choice5_header` list → "Complete.", which queues that
/// quest's own `[queue,<quest>_complete]` script. The path is targeted: only
/// the required quest's completion is queued, so no other quest can complete
/// during these cells.
///
/// `dialog` is the quest's `quest_names_enum` label
/// (`content/scripts/general/configs/quest.enum`: index 34 `Lost City`,
/// index 50 `Waterfall Quest`) — the text the native list renders as
/// `<index>. <label>`. `acknowledgement` is the completion boundary: Lost
/// City and Shilo use their completed journal row; Waterfall requires the
/// content's fresh generic completion message and exact visible Waterfall
/// completion-scroll text.
/// Waterfall varp 65 does not transmit to the client: `[waterfall_quest]`
/// has no `transmit=yes`. Its varp update and rewards run in the same server
/// script/tick, so there is no client-visible ordering delay to wait out. The
/// message plus named scroll provide the observable, quest-specific signal.
///
/// Shilo and Lost City set their completion varp and paint the corresponding
/// journal row in their native completion scripts. Their rewards precede
/// `~send_quest_complete`, so the journal acknowledgement remains their
/// completion boundary.
#[derive(Clone, Copy)]
pub(crate) struct NativeQuestPrereq {
    pub(super) dialog: &'static str,
    pub(super) acknowledgement: Proof,
}

/// Shilo Village (`quest_names_enum` 43, journal row `[zombiequeen]` text
/// `Shilo Village`): `%zombiequeen >= ^zombiequeen_complete` (15) is the
/// wooden-gate membership (`quest_zombiequeen.rs2` `[oploc1,_shilo_woodengate]`).
pub(crate) const SHILO_VILLAGE_PREREQ: NativeQuestPrereq = NativeQuestPrereq {
    dialog: "Shilo Village",
    acknowledgement: Proof::QuestDone {
        name: "Shilo Village",
    },
};

/// The native quest-journal command and the labels of its individual-quest
/// path: the first dialog's "Select Individual Quest." branch button, the
/// paginated list's "Next." button and the per-quest "Complete."
/// confirmation. The labels are the dialog's own resume-button texts, so
/// the machine presses a button by what it says, never by page arithmetic.
const QUEST_JOURNAL_CHEAT: &str = "~quest";
const QUEST_SELECT_INDIVIDUAL: &str = "Select Individual Quest.";
const QUEST_PAGE_NEXT: &str = "Next.";
const QUEST_COMPLETE_LABEL: &str = "Complete.";

/// The dialog this machine has already answered: the chat modal it was
/// rendered in and the option texts it carried. `chat.rs2` reuses one
/// interface per dialog shape (`multi4`, `multi5`, `multi3`) and
/// re-registers the *same* components as resume buttons for the question
/// that follows (`if_addresumebutton(multi5:com_5)`), and the engine
/// resumes a paused script with the clicked component
/// (`IfButtonHandler` → `p_pausebutton` → `last_com`). A press repeated
/// into the replaced dialog is therefore not inert — the page list's
/// `Next.` would advance a second page. One press per distinct dialog;
/// the step then waits for the next one, like the player it stands in for.
#[derive(Default)]
pub(crate) struct QuestJournalState {
    answered: Option<(i32, String)>,
}

/// The first option whose text equals `exact` or ends with `suffix`, by
/// index. A named helper: the choice chain in `answer_quest_journal_dialogs`
/// stays a flat `or_else` sequence, so no predicate closure nests inside
/// another closure.
fn quest_option_position(
    snapshot: &GameSnapshot,
    exact: Option<&str>,
    suffix: Option<&str>,
) -> Option<usize> {
    for (index, option) in snapshot.chat_options().iter().enumerate() {
        let text = option.text.as_str();
        let matches = match exact {
            Some(want) => text == want,
            None => false,
        } || match suffix {
            Some(want) => text.ends_with(want),
            None => false,
        };
        if matches {
            return Some(index);
        }
    }
    None
}

/// One game tick of the native quest-journal dialog machine: continue a
/// `BUTTON_CONTINUE` chat IF (the completion's level-ups), else answer the
/// option dialog the individual-quest path waits on (Select Individual
/// Quest. → the required quest's page row → Complete.), else close the
/// modal a completion opened (the quest scroll `send_quest_complete` opens
/// just before it paints the row green). Returns `false` when an option
/// dialog cannot be placed: the preparation step fails explicitly instead
/// of guessing a button.
pub(crate) fn answer_quest_journal_dialogs(
    client: &mut Client,
    snapshot: &GameSnapshot,
    prereq: NativeQuestPrereq,
    state: &mut QuestJournalState,
) -> bool {
    if snapshot.chat_continue_component_id() != -1 {
        let mut ix = Interactions::new(snapshot, client);
        return matches!(
            ix.continue_dialog(None),
            SendResult::Sent { .. } | SendResult::Refused { .. }
        );
    }
    if !snapshot.chat_options().is_empty() {
        let identity = (
            snapshot.modals().chat,
            snapshot
                .chat_options()
                .iter()
                .map(|option| option.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        );
        if state.answered.as_ref() == Some(&identity) {
            // Already answered this dialog; the next one has not landed.
            return true;
        }
        let choice = quest_option_position(snapshot, Some(QUEST_SELECT_INDIVIDUAL), None)
            .or_else(|| quest_option_position(snapshot, Some(QUEST_COMPLETE_LABEL), None))
            .or_else(|| quest_option_position(snapshot, None, Some(prereq.dialog)))
            .or_else(|| quest_option_position(snapshot, Some(QUEST_PAGE_NEXT), None));
        let Some(choice) = choice else {
            return false;
        };
        let mut ix = Interactions::new(snapshot, client);
        return match ix.answer_choice(choice as i32 + 1) {
            SendResult::Sent { .. } => {
                state.answered = Some(identity);
                true
            }
            // Nothing pressable in that snapshot: retry on the next game tick.
            SendResult::Refused { .. } => true,
        };
    }
    let m = snapshot.modals();
    if m.main == -1 && m.side == -1 && m.chat == -1 && m.tutorial == -1 {
        return true;
    }
    let mut ix = Interactions::new(snapshot, client);
    matches!(
        ix.close_modal(),
        SendResult::Sent { .. } | SendResult::Refused { .. }
    )
}

/// Pre-Start native quest prerequisite: send `~quest`, answer its
/// individual-quest dialogs until the required quest's "Complete." queued
/// that quest's own completion script, then drain the completion's
/// scroll/level-up dialogs until the native helper paints the quest's
/// journal row green. That green row is the completion boundary: the stat
/// and inventory reset, the prepared-gear acknowledgements and the
/// hostile-field teleport all follow it, so no quest reward can arrive
/// after Start. The step's game-tick budget bounds a preparation that never
/// acknowledges — the run fails before Start instead of starting without
/// the prerequisite.
///
/// The first step re-sends `~quest` every tick until the dialog appears.
/// `@debug_quests` opens its dialog only when `p_finduid(uid)` returns
/// true, and the engine returns false while the player is protected,
/// delayed or inside a modal (`PlayerOps.ts` `P_FINDUID` →
/// `Player.canAccess`). Right after the seed relog those states are still
/// settling, so one send can exit silently with no dialog; the next tick's
/// send lands once the player is free. The send stays quiet while a
/// choice dialog is already open, so it cannot close the dialog it opened.
pub(crate) fn quest_prereq_steps(prereq: NativeQuestPrereq) -> [Step; 2] {
    // The machine is re-entered once per observed game tick by the runner's `Repeat`
    // arm; its "already answered this dialog" state is behind a mutex so
    // the step closure stays `Fn + Send + Sync` (the `StepKind` bound).
    let state = std::sync::Mutex::new(QuestJournalState::default());
    [
        Step {
            name: "open the native quest-journal prerequisite dialog before Start",
            kind: StepKind::Repeat {
                send: Box::new(|c, snapshot| {
                    // Never re-send into the dialog the last send opened:
                    // `@debug_quests` starts with `if_close`, which would
                    // close the choice the fixture is about to answer.
                    if snapshot.chat_options().is_empty() {
                        cheat(c, QUEST_JOURNAL_CHEAT);
                    }
                    true
                }),
            },
            wait: Wait {
                arm: Proof::ChatChoice,
                budget_ticks: 200,
            },
        },
        Step {
            name: "answer the quest-journal dialogs until the required quest is acknowledged",
            kind: StepKind::Repeat {
                send: Box::new(move |c, snapshot| {
                    let Ok(mut state) = state.lock() else {
                        return false;
                    };
                    answer_quest_journal_dialogs(c, snapshot, prereq, &mut state)
                }),
            },
            wait: Wait {
                arm: prereq.acknowledgement,
                budget_ticks: 600,
            },
        },
    ]
}
