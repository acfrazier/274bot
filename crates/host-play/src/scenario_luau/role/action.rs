use super::*;

impl Role {
    /// Admit one non-walk normal action as an open File root, or fail the run.
    pub(crate) fn admit_action(
        &self,
        run: &super::super::FileRun,
        snapshot: &GameSnapshot,
        request: &script::interact::InteractReq,
    ) -> Option<u64> {
        if self.fenced() || !run.0.check_deadline() {
            return None;
        }
        let mut state = self.state.lock();
        match Self::open_action(&run.0, &mut state, snapshot, request) {
            Ok(id) => {
                self.ready.store(false, Ordering::Release);
                Some(id)
            }
            Err(error) => {
                run.0.fail(format!("{}: {error}", self.name));
                None
            }
        }
    }

    pub(super) fn open_action(
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
        request: &script::interact::InteractReq,
    ) -> Result<u64, String> {
        let session = snapshot.gens().session;
        if state.root.is_some() || state.action.is_some() {
            return Err("conflicting open root".into());
        }
        if state.session != Some(session) {
            return Err("File action has a stale session".into());
        }
        let subject = root_owner(run, state)?;
        let action = super::super::actions::resolve(request, snapshot)?;
        let contract = run.plan.provenance.action_contract(action, snapshot)?;
        if subject
            && !matches!(
                contract.closure,
                super::super::contracts::Closure::Terminal(_)
            )
        {
            // A sealed subject cannot admit the silence check or receive a
            // window that a no-effect closure needs.
            return Err(format!(
                "subject action contract {} needs a direct File root",
                contract.id
            ));
        }
        state.next_root = state.next_root.checked_add(1).ok_or("root ids exhausted")?;
        let id = ACTION_ROOT_BASE | state.next_root;
        state.journal.record_action(session, id, false)?;
        state.record(
            json!({"root":id,"disposition":"Admitted","session":session,"tick":snapshot.tick(),
            "action":format!("{action:?}"),"contract":contract.id,"subject":subject}),
        )?;
        for check in &mut state.checks {
            if check.handle
                && check.link_future_root
                && check.follows.is_none()
                && check.outcome.is_none()
            {
                check.root = Some(id);
            }
        }

        state.action = Some(super::super::actions::ActionRoot::new(
            id, session, action, contract, subject,
        ));
        Ok(id)
    }

    /// Record the native send result of the single root dispatched this frame.
    pub(crate) fn note_action_send(
        &self,
        run: &super::super::FileRun,
        snapshot: &GameSnapshot,
        id: u64,
        sent: bool,
    ) {
        let mut state = self.state.lock();
        if let Err(error) = Self::note_send(&mut state, snapshot, id, sent) {
            run.0.fail(format!("{}: {error}", self.name));
        }
    }

    /// Record the native send of the admitted root, or retire it as never sent.
    fn note_send(
        state: &mut State,
        snapshot: &GameSnapshot,
        id: u64,
        sent: bool,
    ) -> Result<(), String> {
        let session = snapshot.gens().session;
        let root = state
            .action
            .as_mut()
            .filter(|root| root.request == id && !root.sent() && root.session == session)
            .ok_or("native send does not match the admitted action root")?;
        if sent {
            root.note_send(snapshot);
            state.journal.note_sent(session, id)?;
            state.record(json!({"root":id,"send":"sent","tick":snapshot.tick()}))
        } else {
            state.action = None;
            state.record(json!({"root":id,"disposition":"NeverSent"}))
        }
    }

    pub(super) fn poll_action(
        &self,
        run: &Run,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        let Some(root) = state.action.as_mut() else {
            return Ok(());
        };
        let varp = run
            .fixtures
            .get()
            .ok_or("missing bound fixture definitions")?
            .barrier_varp()?;
        if let Some(certificate) = root.poll_window(client, snapshot, varp)? {
            let root = state.action.take().ok_or("closed root disappeared")?;
            if let super::super::contracts::Closure::SilentGuard { skill, level, item } =
                root.contract.closure
            {
                state.paired.push(super::super::actions::PairedControl {
                    item,
                    skill,
                    level,
                    silent_root: root.request,
                });
            }
            state.record(certificate)?;
        }
        Ok(())
    }

    /// Fail the run: the slot produced `kind`, a game effect outside every
    /// admitted File contract.
    pub(crate) fn reject_effect(&self, run: &super::super::FileRun, kind: &str) {
        run.0.fail(format!(
            "{}: {kind} lacks an admitted File effect-closure contract",
            self.name
        ));
    }
    /// Close the open subject root from its contract's own terminal
    /// observer: the fresh post-send terminal record, or the settled arrival
    /// at the last aim. A watch never closes it.
    pub(super) fn close_subject_roots(
        run: &Run,
        state: &mut State,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        if let Some(root) = state.root.as_mut().filter(|root| root.subject) {
            if let Some((send, first)) = root.settled_closure(snapshot) {
                let mut record = walk_closure(run, root, send, first, snapshot)?;
                record["check"] = json!("subject-contract-observer");
                state.root = None;
                state.record(record)?;
            }
        }
        if let Some(root) = state
            .action
            .as_mut()
            .filter(|root| root.subject && root.sent())
        {
            if let Some(evidence) = root.terminal_closure(snapshot)? {
                let root = state.action.take().ok_or("closed root disappeared")?;
                state.record(json!({"root":root.request,"disposition":"EffectClosed","route":"AdmittedCheckMatched",
                    "subject":true,"check":"subject-contract-observer","contract":root.contract.id,
                    "citations":root.contract.citations,"terminal_record":evidence}))?;
            }
        }
        Ok(())
    }
}
