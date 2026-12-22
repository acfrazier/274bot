//! The `Reading` phase of a progress attempt backed by Quester `QuestDoc`.

use super::failure::error_reason;
use super::*;
use api::quest_progress::{EvidenceStamp, JournalRead};
use api::selected::{Gap, Truth};

enum ProgressRead {
    Continue,
    Done(ProgressPage),
    Idle,
}

struct ProgressReadState<'a> {
    since: &'a mut Option<Duration>,
    journal: &'a mut Option<Box<ActionHandle<JournalMachine>>>,
}

fn quest_colour(
    doc: &QuestDoc,
    quests: &QuestCatalog,
    snapshot: api::snapshot::SnapshotView<'_>,
) -> Option<QuestListStatus> {
    let facts = quests.quest(&doc.id).ok()?;
    let rows = snapshot.quest_statuses()?;
    rows.value
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case(&facts.display))
        .map(|row| row.status())
}

fn has_journal_markers(doc: &QuestDoc) -> bool {
    doc.sequences
        .iter()
        .any(|seq| !seq.journal_markers.is_empty())
}

fn resolve_colour_row(
    doc: &QuestDoc,
    colour: QuestListStatus,
    evidence: EvidenceStamp,
) -> Arc<QuestProgressRow> {
    let (stage, complete) = match colour {
        QuestListStatus::NotStarted => (Knowledge::Known(Arc::from("0")), Truth::False),
        QuestListStatus::Complete => (Knowledge::Known(Arc::from("complete")), Truth::True),
        QuestListStatus::InProgress => (Knowledge::Known(Arc::from("in_progress")), Truth::False),
        QuestListStatus::Unknown => (
            Knowledge::Unknown(Gap {
                code: "quest-colour-unknown".into(),
                sources: Arc::from([]),
            }),
            Truth::Unknown,
        ),
    };
    Arc::new(QuestProgressRow {
        quest: Arc::from(doc.id.as_str()),
        display: Arc::from(doc.display.as_str()),
        colour,
        stage,
        complete,
        rule: Knowledge::Known(Arc::from("colour")),
        flags: Arc::from([]),
        evidence,
        journal_read: false,
        binding: Arc::from("default"),
        role: None,
    })
}

fn seq_matches_journal(seq: &crate::quester::schema::QuestSequence, normalized: &str) -> bool {
    !seq.journal_markers.is_empty()
        && seq
            .journal_markers
            .iter()
            .any(|m| normalized.contains(&crate::quest_journal::normalize_text(m)))
}

fn resolve_journal_row(doc: &QuestDoc, read: &JournalRead) -> Arc<QuestProgressRow> {
    let normalized = normalize_journal(&read.lines);
    let matched = doc
        .sequences
        .iter()
        .rev()
        .find(|seq| seq_matches_journal(seq, &normalized))
        .map(|seq| Arc::<str>::from(seq.stage.to_string()));
    let stage = match matched {
        Some(stage) => Knowledge::Known(stage),
        None => Knowledge::Unknown(Gap {
            code: "journal-no-match".into(),
            sources: Arc::from([]),
        }),
    };
    Arc::new(QuestProgressRow {
        quest: Arc::from(doc.id.as_str()),
        display: Arc::from(doc.display.as_str()),
        colour: QuestListStatus::InProgress,
        stage,
        complete: Truth::False,
        rule: Knowledge::Known(Arc::from("journal")),
        flags: Arc::from([]),
        evidence: read.acquired,
        journal_read: true,
        binding: Arc::from("default"),
        role: None,
    })
}

fn progress_journal_title_open(snapshot: &api::snapshot::SnapshotView<'_>, expected: &str) -> bool {
    snapshot
        .journal_widgets(ROOT_289, TITLE_289)
        .is_some_and(|page| title_matches(page.value.title, expected))
}

fn progress_main_modal_occupied(
    modal: api::snapshot::JournalModalView<'_>,
    snapshot: &api::snapshot::SnapshotView<'_>,
    prepared: &PreparedProgress,
    doc: &QuestDoc,
) -> bool {
    if modal.root == ROOT_289 {
        let expected = prepared
            .quests
            .quest(&doc.id)
            .ok()
            .and_then(|facts| facts.journal_title.as_deref());
        return !expected.is_some_and(|expected| progress_journal_title_open(snapshot, expected));
    }
    modal.root != -1 || !modal.texts.is_empty()
}

fn progress_modal_occupied(
    snapshot: &api::snapshot::SnapshotView<'_>,
    prepared: &PreparedProgress,
    doc: &QuestDoc,
) -> bool {
    snapshot
        .main_modal()
        .is_some_and(|modal| progress_main_modal_occupied(modal.value, snapshot, prepared, doc))
        || snapshot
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
        } else if let Some(doc) = prepared.doc.as_deref() {
            progress_doc_terminal(
                *token,
                prepared,
                ProgressReadState {
                    since: &mut *since,
                    journal: &mut *journal,
                },
                doc,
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

fn progress_journal_terminal(
    token: u64,
    prepared: &PreparedProgress,
    handle: &ActionHandle<JournalMachine>,
    actions: &mut NativeActions,
    cx: &mut crate::native::ActionContext<'_>,
) -> (ProgressRead, Option<(EvidenceStamp, EvidenceStamp)>) {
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
            let read = if let Some(doc) = prepared.doc.as_deref() {
                ProgressRead::Done(ProgressPage::Done {
                    token,
                    row: resolve_journal_row(doc, &read),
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

fn progress_doc_terminal(
    token: u64,
    prepared: &PreparedProgress,
    state: ProgressReadState<'_>,
    doc: &QuestDoc,
    actions: &mut NativeActions,
    cx: &mut crate::native::ActionContext<'_>,
) -> (ProgressRead, Option<(EvidenceStamp, EvidenceStamp)>) {
    let colour = quest_colour(doc, &prepared.quests, cx.snapshot());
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
    if colour == QuestListStatus::InProgress && has_journal_markers(doc) {
        if progress_modal_occupied(&cx.snapshot(), prepared, doc) {
            return (
                ProgressRead::Done(ProgressPage::Refused {
                    token,
                    reason: "busy".into(),
                }),
                None,
            );
        }
        return begin_journal_read(
            token,
            prepared,
            JournalRequest {
                quest: api::selected::FactKey::new(doc.id.as_str()),
                facts: Arc::clone(&prepared.quests),
                modal_close: crate::interact::ModalCloseCapability::none(),
            },
            (state.journal, actions, cx),
        );
    }
    (
        ProgressRead::Done(ProgressPage::Done {
            token,
            row: resolve_colour_row(doc, colour, cx.evidence()),
        }),
        None,
    )
}

fn progress_name_terminal(
    token: u64,
    prepared: &PreparedProgress,
    journal: &mut Option<Box<ActionHandle<JournalMachine>>>,
    actions: &mut NativeActions,
    cx: &mut crate::native::ActionContext<'_>,
) -> (ProgressRead, Option<(EvidenceStamp, EvidenceStamp)>) {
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
        Some(_) => begin_journal_read(
            token,
            prepared,
            JournalRequest {
                quest: facts.id.clone(),
                facts: Arc::clone(&prepared.quests),
                modal_close: crate::interact::ModalCloseCapability::none(),
            },
            (journal, actions, cx),
        ),
    }
}

fn begin_journal_read(
    token: u64,
    prepared: &PreparedProgress,
    request: JournalRequest,
    (journal, actions, cx): (
        &mut Option<Box<ActionHandle<JournalMachine>>>,
        &mut NativeActions,
        &mut crate::native::ActionContext<'_>,
    ),
) -> (ProgressRead, Option<(EvidenceStamp, EvidenceStamp)>) {
    match actions.begin::<JournalMachine>(request, cx) {
        Ok(handle) => {
            let handle = journal.insert(Box::new(handle));
            if cx.may_continue_this_tick() {
                return progress_journal_terminal(token, prepared, handle, actions, cx);
            }
            (ProgressRead::Continue, None)
        }
        Err(error) => (
            ProgressRead::Done(ProgressPage::Refused {
                token,
                reason: error_reason(error),
            }),
            None,
        ),
    }
}
