use super::*;

impl Role {
    pub(in crate::scenario_luau) fn pending_shot(&self) -> Option<FileShotRequest> {
        self.shot
            .lock()
            .as_ref()
            .filter(|shot| shot.result.is_none() && shot.visible)
            .map(|shot| shot.request.clone())
    }

    pub(in crate::scenario_luau) fn complete_shot(
        &self,
        request: &FileShotRequest,
        presented_tick: u64,
        output: Result<std::path::PathBuf, String>,
    ) -> Result<(), String> {
        let mut shot = self.shot.lock();
        let shot = shot
            .as_mut()
            .filter(|shot| &shot.request == request && shot.result.is_none() && shot.visible)
            .ok_or("capture completion does not match a pending request")?;
        shot.result = Some(output.and_then(|path| {
            if presented_tick <= request.tick || !path.is_file() {
                return Err(
                    "capture did not identify a fresh presented frame and durable file".into(),
                );
            }
            Ok((presented_tick, path))
        }));
        Ok(())
    }
    pub(super) fn request_shot(
        &self,
        run: &Run,
        snapshot: &GameSnapshot,
        sequence: Option<u64>,
        label: String,
        options: ShotOptions,
    ) -> Result<(), String> {
        if !run.plan.headed {
            return Err("capture requires a headed File plan".into());
        }
        scenario::file_scenario::capture_label(&label)?;
        let mut shot = self.shot.lock();
        if shot.is_some() {
            return Err("capture already pending".into());
        }
        *shot = Some(Shot {
            request: FileShotRequest {
                id: sequence.unwrap_or(u64::MAX),
                account: self.account.clone(),
                label,
                session: snapshot.gens().session,
                tick: u64::from(snapshot.tick()),
                plan_id: run.id,
            },
            sequence,
            result: None,
            visible: options.tab.is_none(),
            options,
            later_from: None,
        });
        Ok(())
    }

    /// Owner-side shot preparation: the normal SideTab interaction before the
    /// first capture, and the monotonic delay before the `-later` capture.
    pub(super) fn prepare_shot(
        &self,
        client: &mut Client,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        let mut slot = self.shot.lock();
        let Some(shot) = slot.as_mut().filter(|shot| !shot.visible) else {
            return Ok(());
        };
        if let Some(started) = shot.later_from {
            let delay = shot
                .options
                .again_after
                .ok_or("later capture has no delay")?;
            if started.elapsed() >= delay {
                shot.request.tick = u64::from(snapshot.tick());
                shot.visible = true;
            }
            return Ok(());
        }
        let tab = shot.options.tab.ok_or("hidden capture has no tab")?;
        let mut interactions = api::interact::Interactions::new(snapshot, client);
        if !matches!(
            interactions.click_side_tab(tab),
            api::interact::SendResult::Sent { .. }
        ) {
            return Err(format!("capture side tab {tab} is unavailable"));
        }
        // The capture must present a frame after this tab selection.
        shot.request.tick = u64::from(snapshot.tick());
        shot.visible = true;
        Ok(())
    }

    pub(super) fn observe_shot(
        &self,
        state: &mut State,
        snapshot: &GameSnapshot,
    ) -> Result<bool, String> {
        let mut slot = self.shot.lock();
        let Some(shot) = slot.as_mut() else {
            return Ok(true);
        };
        if snapshot.gens().session != shot.request.session {
            return Err("capture session changed".into());
        }
        let Some(result) = shot.result.take() else {
            return Ok(false);
        };
        let (presented_tick, path) = result?;
        state.record(json!({"shot":shot.request.label,"request":shot.request.id,"session":shot.request.session,"tab":shot.options.tab,"presented_tick":presented_tick,"path":path}))?;
        if let (Some(_), None) = (shot.options.again_after, shot.later_from) {
            // The first capture is written; the `-later` capture has its own
            // request, presented frame and write identity.
            shot.later_from = Some(Instant::now());
            shot.visible = false;
            shot.request.label.push_str("-later");
            return Ok(false);
        }
        if let Some(sequence) = shot.sequence {
            self.complete(state, sequence, ExtensionPayload::Unit)?;
        } else {
            state.terminal_shot_written = true;
        }
        *slot = None;
        Ok(true)
    }
}
