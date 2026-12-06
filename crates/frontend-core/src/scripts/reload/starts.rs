use std::path::Path;
use std::sync::Arc;

use super::transaction::assignment_selection;
use super::work::{StartDemand, StartPreparation, StartStage};
use crate::scripts::{
    arm_flags, script_active, wall_member, CardSource, PendingCard, PendingStart, SchemaRef,
    Scripts, StartKind,
};
use crate::session::{OperatorSession, ScriptStart};

const MAX_PENDING_STARTS: usize = 64;

struct ReadyStart {
    card: Box<script_js::JsCard>,
    siblings: Vec<(String, String)>,
    bag: Option<serde_json::Map<String, serde_json::Value>>,
    fingerprint: Option<String>,
}

impl Scripts {
    pub(in crate::scripts) fn queue_loaded_start<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        profile: &str,
        selection: &script::ScriptSel,
        catalog_root: Option<&Path>,
        kind: StartKind,
        tallied: bool,
    ) -> Result<(), script::StartLoadError> {
        let script::ScriptSel::Loaded(source, lookup) = selection else {
            unreachable!("only loaded Starts use preparation work")
        };
        let source = *source;
        let lookup = lookup.as_str();
        if let Some(preparing) = self.async_work.starts.get(profile) {
            if start_demand_matches(preparing, kind, source, lookup) {
                return Ok(());
            }
            return Err(script::StartLoadError::Waiting(
                "script Start preparation already pending".into(),
            ));
        }
        if self.async_work.starts.len() >= MAX_PENDING_STARTS {
            return Err(script::StartLoadError::Refused(format!(
                "script Start preparation limit reached ({MAX_PENDING_STARTS})"
            )));
        }
        let wait_for_catalog = self.wait_for_catalog_start(source);
        if wait_for_catalog && self.async_work.catalog.is_none() {
            self.ensure_catalog_for_start(catalog_root)?;
        }
        let stage = self.loaded_start_stage(source, lookup, wait_for_catalog)?;
        let (generation, had_arm, latched) = self.start_generation_and_arms(core, profile);
        self.async_work.starts.insert(
            profile.to_string(),
            StartPreparation {
                generation,
                demand: StartDemand {
                    selection: selection.clone(),
                    kind,
                    tallied,
                    catalog_root: catalog_root.map(Path::to_path_buf),
                    assignment: assignment_selection(core, profile),
                    had_arm,
                    latched,
                },
                stage,
            },
        );
        if !wait_for_catalog {
            if let Err(error) = self.submit_start_preparation(profile) {
                self.async_work.starts.remove(profile);
                return Err(script::StartLoadError::Refused(error));
            }
        }
        Ok(())
    }

    fn start_generation_and_arms<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        profile: &str,
    ) -> (u64, bool, bool) {
        let generation = self.async_work.next_generation();
        let (had_arm, latched) = arm_flags(core, profile);
        (generation, had_arm, latched)
    }

    fn wait_for_catalog_start(&self, source: script::ScriptSource) -> bool {
        source == script::ScriptSource::Catalog
            && (self.async_work.catalog.is_some()
                || !self.catalog_filled
                || self.catalog_root.is_none())
    }

    fn ensure_catalog_for_start(
        &mut self,
        root: Option<&Path>,
    ) -> Result<(), script::StartLoadError> {
        let root = root.ok_or_else(|| {
            script::StartLoadError::Refused("catalog root is not available".into())
        })?;
        self.request_catalog_fill(root)
            .map_err(|error| script::StartLoadError::Refused(error.to_string()))?;
        Ok(())
    }

    fn loaded_start_stage(
        &mut self,
        source: script::ScriptSource,
        lookup: &str,
        wait_for_catalog: bool,
    ) -> Result<StartStage, script::StartLoadError> {
        if wait_for_catalog {
            return Ok(StartStage::WaitingCatalog);
        }
        let snapshot = self
            .start_snapshot(source, lookup)
            .map_err(script::StartLoadError::Refused)?;
        Ok(StartStage::Pending { snapshot })
    }

    fn start_snapshot(
        &self,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<Arc<script_js::CardPreparationSnapshot>, String> {
        let card = self.startable_card(source, lookup)?;
        if let Some(reason) = &card.unloadable {
            return Err(reason.line());
        }
        Ok(Arc::new(
            self.js
                .card_preparation_snapshot(source, lookup, None)?
                .force_prepare(),
        ))
    }

    pub(super) fn card_snapshot_current(
        &self,
        source: script::ScriptSource,
        lookup: &str,
        snapshot: &script_js::CardPreparationSnapshot,
    ) -> bool {
        self.js.get(source, lookup).is_some_and(|card| {
            snapshot.matches_card(card)
                && self.js.stored_fingerprint(&card.identity_key()) == snapshot.stored_fingerprint()
        })
    }

    fn submit_start_preparation(&mut self, profile: &str) -> Result<(), String> {
        let Some(preparation) = self.async_work.starts.get(profile) else {
            return Ok(());
        };
        let StartStage::Pending { snapshot } = &preparation.stage else {
            return Ok(());
        };
        let generation = preparation.generation;
        let snapshot = Arc::clone(snapshot);
        let input = script::preparation::PreparationInput::new(
            generation,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
        )
        .map_err(|error| error.to_string())?;
        let work = Arc::clone(&snapshot).cooperative_prepare();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Card,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                if let Some(preparation) = self.async_work.starts.get_mut(profile) {
                    if preparation.generation == generation {
                        preparation.stage = StartStage::Running { snapshot, task };
                    }
                }
                Ok(())
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(in crate::scripts) fn poll_script_work<Io>(&mut self, core: &mut OperatorSession<Io>) {
        self.poll_catalog_job();
        crate::marked::poll_pending_catalog_assignment(core, self);
        self.poll_transpile_job();
        self.poll_start_preparation(core);
    }

    fn poll_start_preparation<Io>(&mut self, core: &mut OperatorSession<Io>) {
        let Some(profile) = self.ready_start_profile() else {
            return;
        };
        let Some(mut preparation) = self.async_work.starts.remove(&profile) else {
            return;
        };
        let done = match preparation.stage {
            StartStage::WaitingCatalog => self.step_waiting_start(&profile, &mut preparation),
            StartStage::Pending { snapshot } => {
                preparation.stage = StartStage::Pending { snapshot };
                self.step_pending_start(&profile, preparation);
                return;
            }
            StartStage::Running { .. } => self.step_running_start(core, &profile, &mut preparation),
            StartStage::Ready { .. } => {
                self.step_ready_start(core, &profile, &mut preparation);
                true
            }
        };
        if done {
            return;
        }
        self.async_work.starts.insert(profile.clone(), preparation);
        if let Err(error) = self.submit_start_preparation(&profile) {
            if let Some(preparation) = self.async_work.starts.remove(&profile) {
                self.report_demand_failure(&profile, &preparation.demand, error);
            }
        }
    }

    fn ready_start_profile(&self) -> Option<String> {
        self.async_work
            .starts
            .iter()
            .find_map(|(profile, preparation)| {
                let ready = match &preparation.stage {
                    StartStage::WaitingCatalog => self.async_work.catalog.is_none(),
                    StartStage::Pending { .. } | StartStage::Ready { .. } => true,
                    StartStage::Running { task, .. } => {
                        task.is_finished() && !self.operator_settings_loading()
                    }
                };
                if ready {
                    Some(profile.clone())
                } else {
                    None
                }
            })
    }

    fn step_waiting_start(&mut self, profile: &str, preparation: &mut StartPreparation) -> bool {
        if let Some(Err(error)) = self.async_work.catalog_fill_result.as_ref() {
            let error = error.to_string();
            self.report_demand_failure(profile, &preparation.demand, error);
            return true;
        }
        if !self.catalog_filled || self.catalog_root.is_none() {
            let Some(root) = preparation.demand.catalog_root.as_deref() else {
                self.report_demand_failure(
                    profile,
                    &preparation.demand,
                    "catalog root is not available".into(),
                );
                return true;
            };
            if let Err(error) = self.request_catalog_fill(root) {
                let error = error.to_string();
                self.report_demand_failure(profile, &preparation.demand, error);
                return true;
            }
            return false;
        }
        let script::ScriptSel::Loaded(source, lookup) = preparation.demand.selection.clone() else {
            unreachable!("only loaded Starts use preparation work")
        };
        match self.start_snapshot(source, &lookup) {
            Ok(snapshot) => {
                preparation.stage = StartStage::Pending { snapshot };
                false
            }
            Err(error) => {
                self.report_demand_failure(profile, &preparation.demand, error);
                true
            }
        }
    }

    fn step_pending_start(&mut self, profile: &str, preparation: StartPreparation) {
        self.async_work
            .starts
            .insert(profile.to_string(), preparation);
        if let Err(error) = self.submit_start_preparation(profile) {
            if let Some(preparation) = self.async_work.starts.remove(profile) {
                self.report_demand_failure(profile, &preparation.demand, error);
            }
        }
    }

    fn step_running_start<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        preparation: &mut StartPreparation,
    ) -> bool {
        let stage = std::mem::replace(&mut preparation.stage, StartStage::WaitingCatalog);
        let StartStage::Running { snapshot, task } = stage else {
            unreachable!("running stage matched")
        };
        let script::ScriptSel::Loaded(source, lookup) = preparation.demand.selection.clone() else {
            unreachable!("only loaded Starts use preparation work")
        };
        let (card, siblings) = match self.join_start_outcome(source, &lookup, &snapshot, task) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.report_demand_failure(profile, &preparation.demand, error);
                return true;
            }
        };
        let identity = card.identity_key();
        let bag = match self.merged_profile_bag(
            core,
            profile,
            CardSource::from_script(source),
            &card.name,
            &card.path,
            SchemaRef::new(&card.settings_schema),
        ) {
            Ok(bag) => bag,
            Err(error) => {
                self.report_demand_failure(profile, &preparation.demand, error);
                return true;
            }
        };
        let bag = (!bag.is_empty()).then_some(bag);
        let fingerprint = self.js.stored_fingerprint(&identity).map(str::to_owned);
        preparation.stage = StartStage::Ready {
            card: Box::new(card),
            siblings,
            bag,
            fingerprint,
        };
        false
    }

    fn join_start_outcome(
        &mut self,
        source: script::ScriptSource,
        lookup: &str,
        snapshot: &Arc<script_js::CardPreparationSnapshot>,
        task: script::preparation::PreparedTask<Result<script_js::CardPreparationOutcome, String>>,
    ) -> Result<(script_js::JsCard, Vec<(String, String)>), String> {
        match task.join() {
            Ok(Ok(script_js::CardPreparationOutcome::Prepared(mut prepared))) => {
                if !self.card_snapshot_current(source, lookup, snapshot) {
                    Err("card changed while it was being prepared".into())
                } else {
                    let siblings = std::mem::take(&mut prepared.siblings);
                    let card = self.js.commit_prepared_in_memory(prepared, false);
                    if card.source == script::ScriptSource::File {
                        self.queue_file_cards_persist(None);
                    }
                    Ok((card, siblings))
                }
            }
            Ok(Ok(script_js::CardPreparationOutcome::Unchanged)) => {
                Err("forced Start preparation returned unchanged".into())
            }
            Ok(Ok(script_js::CardPreparationOutcome::Failed { error, failure })) => {
                self.js.record_failure(failure);
                Err(error)
            }
            Ok(Ok(script_js::CardPreparationOutcome::Confirmed)) => {
                Err("unexpected confirmation result".into())
            }
            Ok(Err(error)) => Err(error),
            Err(error) => Err(error.to_string()),
        }
    }

    fn step_ready_start<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        preparation: &mut StartPreparation,
    ) {
        let stage = std::mem::replace(&mut preparation.stage, StartStage::WaitingCatalog);
        let StartStage::Ready {
            card,
            siblings,
            bag,
            fingerprint,
        } = stage
        else {
            unreachable!("ready stage matched")
        };
        let ready = ReadyStart {
            card,
            siblings,
            bag,
            fingerprint,
        };
        if let Some(reason) = self.ready_start_block_reason(core, profile, preparation, &ready) {
            self.skip_preparing_start(profile, &preparation.demand, reason);
            return;
        }
        self.launch_ready_start(core, profile, preparation, ready);
    }

    fn ready_start_block_reason<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        preparation: &StartPreparation,
        ready: &ReadyStart,
    ) -> Option<&'static str> {
        if !wall_member(core, profile) || core.removal_pending(profile) {
            return Some("removed");
        }
        if assignment_selection(core, profile) != preparation.demand.assignment {
            return Some("reassigned");
        }
        let (has_arm, latched_now) = arm_flags(core, profile);
        let arm_lost = preparation.demand.had_arm && !has_arm;
        let logout = !preparation.demand.latched && latched_now;
        if arm_lost || logout {
            return Some(if arm_lost {
                "disconnected"
            } else {
                "logged out"
            });
        }
        start_card_block(self, core, profile, preparation, ready)
    }

    fn launch_ready_start<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        preparation: &mut StartPreparation,
        ready: ReadyStart,
    ) {
        let ReadyStart {
            card,
            siblings,
            bag,
            fingerprint,
        } = ready;
        let start = ScriptStart::load(card.js.clone(), card.checked, bag.clone(), siblings.clone());
        match core.start_script(profile, start, Some(card.identity_key())) {
            Ok(_) => {
                self.starts.insert(
                    profile.to_string(),
                    PendingStart {
                        card: PendingCard::Loaded(card),
                        kind: preparation.demand.kind,
                        tallied: preparation.demand.tallied,
                    },
                );
            }
            Err(script::StartLoadError::Waiting(_)) => {
                self.async_work.starts.insert(
                    profile.to_string(),
                    StartPreparation {
                        generation: preparation.generation,
                        demand: preparation.demand.clone(),
                        stage: StartStage::Ready {
                            card,
                            siblings,
                            bag,
                            fingerprint,
                        },
                    },
                );
            }
            Err(error) => {
                let diagnostic = self
                    .js
                    .record_start_result(&card, Err(error))
                    .err()
                    .unwrap_or_else(|| "script Start refused".into());
                self.report_demand_failure(profile, &preparation.demand, diagnostic);
            }
        }
    }

    fn report_demand_failure(&mut self, profile: &str, demand: &StartDemand, error: String) {
        self.report_start_failure(profile, demand.kind, demand.tallied, error);
    }

    /// A preparation withdrawn before its Start ran. Its tally row (when a
    /// bulk Start holds it) or its notice says why, and every Start command
    /// waiting on it settles, tallied or not: a single Start and a fleet
    /// Start that joined it share the preparation.
    fn skip_preparing_start(&mut self, profile: &str, demand: &StartDemand, reason: &str) {
        if demand.tallied {
            self.skip_unstarted_tally(profile, reason);
            return;
        }
        match demand.kind {
            StartKind::Start => self.show(format!("script: {reason}")),
            StartKind::Reload => self.show(format!("reload: {profile}: {reason}")),
            StartKind::RestartSettings => {
                self.show(format!("Restart skipped for {profile}: {reason}"))
            }
        }
        self.start_command_skips
            .push((profile.to_string(), reason.to_string()));
    }
}

fn start_demand_matches(
    preparing: &StartPreparation,
    kind: StartKind,
    source: script::ScriptSource,
    lookup: &str,
) -> bool {
    preparing.demand.kind == kind
        && matches!(
            &preparing.demand.selection,
            script::ScriptSel::Loaded(existing_source, existing_lookup)
                if *existing_source == source && existing_lookup == lookup
        )
}

fn start_card_block<Io>(
    scripts: &mut Scripts,
    core: &mut OperatorSession<Io>,
    profile: &str,
    preparation: &StartPreparation,
    ready: &ReadyStart,
) -> Option<&'static str> {
    let script::ScriptSel::Loaded(source, lookup) = &preparation.demand.selection else {
        unreachable!("only loaded Starts use preparation work")
    };
    let identity = ready.card.identity_key();
    if scripts.js.get(*source, lookup).is_none_or(|current| {
        current.identity_key() != identity
            || scripts.js.stored_fingerprint(&identity) != ready.fingerprint.as_deref()
    }) {
        return Some("card changed");
    }
    if script_active(core, profile) {
        return Some("script already active");
    }
    None
}
