//! The `Reading` phase of a progress attempt: poll a started journal read, or
//! resolve a compiled path or a requested name into the terminal progress page.

use super::failure::error_reason;
use super::*;

/// One frame's read outcome: keep the `Reading` state, or publish a terminal
/// page and go idle.
enum ProgressRead {
    Continue,
    Done(ProgressPage),
    /// Go idle without publishing a page (the name read found no request).
    Idle,
}

/// The mutable `Reading` state a terminal read may update.
struct ProgressReadState<'a> {
    since: &'a mut Option<Duration>,
    journal: &'a mut Option<Box<ActionHandle<JournalMachine>>>,
}

/// Flatten a `Knowledge` value to the row's stage/rule fact. A `Partial`
/// reports its first gap, or a synthetic one when empty.
fn knowledge(value: Knowledge<api::selected::FactKey>) -> Knowledge<Arc<str>> {
    match value {
        Knowledge::Known(value) => Knowledge::Known(value.0),
        Knowledge::Unknown(gap) => Knowledge::Unknown(gap),
        Knowledge::Partial { gaps, .. } => {
            Knowledge::Unknown(gaps.first().cloned().unwrap_or_else(|| api::selected::Gap {
                code: "partial-progress".into(),
                sources: Arc::from([]),
            }))
        }
    }
}

fn row(
    path: &CompiledPath,
    progress: api::quest_progress::QuestProgress,
    colour: QuestListStatus,
    journal_read: bool,
) -> Arc<QuestProgressRow> {
    Arc::new(QuestProgressRow {
        quest: progress.quest.0,
        display: Arc::clone(&path.display_name),
        colour,
        stage: knowledge(progress.stage),
        complete: progress.complete,
        rule: knowledge(progress.rule),
        flags: progress.flags,
        evidence: progress.evidence,
        journal_read,
        binding: progress.binding.0,
        role: progress.role.map(|role| role.0),
    })
}

/// Whether the quest journal title for `expected` is open on the journal tab.
fn progress_journal_title_open(snapshot: &api::snapshot::SnapshotView<'_>, expected: &str) -> bool {
    snapshot
        .journal_widgets(ROOT_289, TITLE_289)
        .is_some_and(|page| title_matches(page.value.title, expected))
}

/// One observed main modal's occupancy. The `ROOT_289` journal counts as free
/// only when its title page is open; a path-closable root is free; any other
/// visible main modal blocks the read.
fn progress_main_modal_occupied(
    modal: api::snapshot::JournalModalView<'_>,
    snapshot: &api::snapshot::SnapshotView<'_>,
    prepared: &PreparedProgress,
    path: &CompiledPath,
    modal_close: &crate::interact::ModalCloseCapability,
) -> bool {
    if modal.root == ROOT_289 {
        let expected = prepared
            .quests
            .quest(path.id.0.as_ref())
            .ok()
            .and_then(|facts| facts.journal_title.as_deref());
        return !expected.is_some_and(|expected| progress_journal_title_open(snapshot, expected));
    }
    if modal_close.allows(modal.root) {
        return false;
    }
    modal.root != -1 || !modal.texts.is_empty()
}

/// Foreground occupancy of a modal owned by another quest: the main modal (as
/// above) or a visible chat modal blocks the journal read.
fn progress_modal_occupied(
    snapshot: &api::snapshot::SnapshotView<'_>,
    prepared: &PreparedProgress,
    path: &CompiledPath,
    modal_close: &crate::interact::ModalCloseCapability,
) -> bool {
    snapshot.main_modal().is_some_and(|modal| {
        progress_main_modal_occupied(modal.value, snapshot, prepared, path, modal_close)
    }) || snapshot
        .chat_modal()
        .is_some_and(|modal| modal.value.root != -1 || !modal.value.texts.is_empty())
}

impl SlotScript {
    pub(super) fn tick_progress_reading(&mut self, seat: &mut ApiSeat, ctx: &mut ScriptCtx<'_>) {
        let ProgressSeat::Reading {
            token,
            run,
            prepared,
            since,
            journal,
            discarded,
        } = &mut seat.progress
        else {
            return;
        };
        if ctx.compiled.hold {
            return;
        }
        let retained = self
            .retained
            .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default())));
        let mut retained = retained
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut cx = compiled::frame_context(
            ctx,
            *run,
            prepared.revision,
            &mut retained,
            &mut self.native_runtime,
        );
        let mut actions = NativeActions { _private: () };
        let (read, evidence) = if journal.is_some() {
            let handle = journal.as_deref().expect("journal handle present");
            progress_journal_terminal(*token, prepared, handle, &mut actions, &mut cx)
        } else if let Some(path) = prepared.path.as_deref() {
            progress_path_terminal(
                *token,
                prepared,
                ProgressReadState {
                    since: &mut *since,
                    journal: &mut *journal,
                },
                path,
                &mut actions,
                &mut cx,
            )
        } else {
            progress_name_terminal(*token, prepared, &mut *journal, &mut actions, &mut cx)
        };
        #[cfg(feature = "test-hooks")]
        if let Some(evidence) = evidence {
            seat.journal_evidence = Some(evidence);
        }
        #[cfg(not(feature = "test-hooks"))]
        let _ = evidence;
        match read {
            ProgressRead::Continue => {}
            ProgressRead::Idle => seat.progress = ProgressSeat::Idle,
            ProgressRead::Done(terminal) => {
                if !*discarded {
                    seat.progress_page = Some(terminal);
                }
                seat.progress = ProgressSeat::Idle;
            }
        }
    }
}

/// The started journal read settles the attempt: a pending poll keeps the
/// `Reading` state, an error refuses, and a finished read resolves the
/// compiled path or reports the journal evidence.
fn progress_journal_terminal(
    token: u64,
    prepared: &PreparedProgress,
    handle: &ActionHandle<JournalMachine>,
    actions: &mut NativeActions,
    cx: &mut crate::native::ActionContext<'_>,
) -> (
    ProgressRead,
    Option<(
        api::quest_progress::EvidenceStamp,
        api::quest_progress::EvidenceStamp,
    )>,
) {
    match actions.poll(handle, cx) {
        Poll::Pending => (ProgressRead::Continue, None),
        Poll::Ready(Err(error)) => (
            ProgressRead::Done(ProgressPage::Refused {
                token,
                reason: error_reason(error),
            }),
            None,
        ),
        Poll::Ready(Ok(read)) => {
            let evidence = Some((read.acquired, read.closed));
            let read = if let Some(path) = prepared.path.as_deref() {
                ProgressRead::Done(ProgressPage::Done {
                    token,
                    row: row(
                        path,
                        resolve_journal(path, &read, None),
                        QuestListStatus::InProgress,
                        true,
                    ),
                })
            } else {
                ProgressRead::Done(ProgressPage::JournalDone {
                    token,
                    result: Some(Arc::new(JournalEvidence::from_read(&read))),
                })
            };
            (read, evidence)
        }
    }
}

/// A compiled path read: an unknown colour waits eight seconds before it
/// refuses; an in-progress quest with rules checks modal occupancy and then
/// starts the journal read; otherwise the row resolves now.
fn progress_path_terminal(
    token: u64,
    prepared: &PreparedProgress,
    state: ProgressReadState<'_>,
    path: &CompiledPath,
    actions: &mut NativeActions,
    cx: &mut crate::native::ActionContext<'_>,
) -> (
    ProgressRead,
    Option<(
        api::quest_progress::EvidenceStamp,
        api::quest_progress::EvidenceStamp,
    )>,
) {
    let colour = quest_colour(path, &prepared.quests, cx.snapshot());
    let Some(colour) = colour.filter(|colour| *colour != QuestListStatus::Unknown) else {
        let since = state.since.get_or_insert(cx.active_now());
        if cx.active_now().saturating_sub(*since) < Duration::from_secs(8) {
            return (ProgressRead::Continue, None);
        }
        return (
            ProgressRead::Done(ProgressPage::Refused {
                token,
                reason: "unavailable:quest colour".into(),
            }),
            None,
        );
    };
    if colour == QuestListStatus::InProgress && !path.progress.rules.is_empty() {
        // A modal owned by another quest is foreground occupancy, not a failed read.
        if progress_modal_occupied(&cx.snapshot(), prepared, path, &path.modal_close) {
            return (
                ProgressRead::Done(ProgressPage::Refused {
                    token,
                    reason: "busy".into(),
                }),
                None,
            );
        }
        return match actions.begin::<JournalMachine>(
            JournalRequest {
                quest: path.id.clone(),
                facts: Arc::clone(&prepared.quests),
                modal_close: path.modal_close.clone(),
            },
            cx,
        ) {
            Ok(handle) => {
                *state.journal = Some(Box::new(handle));
                (ProgressRead::Continue, None)
            }
            Err(error) => (
                ProgressRead::Done(ProgressPage::Refused {
                    token,
                    reason: error_reason(error),
                }),
                None,
            ),
        };
    }
    (
        ProgressRead::Done(ProgressPage::Done {
            token,
            row: row(
                path,
                resolve_colour(path, colour, cx.evidence()),
                colour,
                false,
            ),
        }),
        None,
    )
}

/// The name-only read (no compiled path): find the requested quest, then
/// either report it journal-done or start its journal read.
fn progress_name_terminal(
    token: u64,
    prepared: &PreparedProgress,
    journal: &mut Option<Box<ActionHandle<JournalMachine>>>,
    actions: &mut NativeActions,
    cx: &mut crate::native::ActionContext<'_>,
) -> (
    ProgressRead,
    Option<(
        api::quest_progress::EvidenceStamp,
        api::quest_progress::EvidenceStamp,
    )>,
) {
    let Some(requested_name) = prepared.requested_name.as_deref() else {
        return (ProgressRead::Idle, None);
    };
    let Some(facts) = prepared
        .quests
        .iter()
        .find(|facts| facts.display.eq_ignore_ascii_case(requested_name))
    else {
        return (
            ProgressRead::Done(ProgressPage::JournalDone {
                token,
                result: None,
            }),
            None,
        );
    };
    let snapshot = cx.snapshot();
    match snapshot.quest_statuses() {
        None => (
            ProgressRead::Done(ProgressPage::Refused {
                token,
                reason: "unavailable:quest tab".into(),
            }),
            None,
        ),
        Some(rows)
            if !rows.value.iter().any(|row| {
                row.name.eq_ignore_ascii_case(&facts.display) && row.component_id >= 0
            }) =>
        {
            (
                ProgressRead::Done(ProgressPage::JournalDone {
                    token,
                    result: None,
                }),
                None,
            )
        }
        Some(_) => match actions.begin::<JournalMachine>(
            JournalRequest {
                quest: facts.id.clone(),
                facts: Arc::clone(&prepared.quests),
                modal_close: crate::interact::ModalCloseCapability::none(),
            },
            cx,
        ) {
            Ok(handle) => {
                *journal = Some(Box::new(handle));
                (ProgressRead::Continue, None)
            }
            Err(error) => (
                ProgressRead::Done(ProgressPage::Refused {
                    token,
                    reason: error_reason(error),
                }),
                None,
            ),
        },
    }
}
