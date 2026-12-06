//! Live native-settings deliveries: the receipt queue a settings save
//! pushes onto the run it belongs to, and the drain that commits each
//! prepared bag and delivers it.

use super::*;
use crate::scripts::{LiveDelivery, LiveSettings, SettingsResult};

/// What one delivery's retained admission attempt produced.
enum Admission {
    /// The delivery holds a worker; drain it.
    Admitted,
    /// WorkAdmission is full; the receipt waits for a later pass.
    Blocked,
    /// The delivery failed and its receipt is recorded.
    Refused,
}

impl<Io> OperatorSession<Io> {
    pub(in crate::session) fn queue_native_delivery(
        &mut self,
        op: OperationId,
        name: String,
        live: LiveSettings,
    ) {
        if self.delivery_run_moved(&name, &live) {
            self.push_rejected_delivery(op, name, LiveDelivery::STALE);
            return;
        }
        if self.deliveries.len() >= MAX_PENDING_NATIVE_SETTINGS {
            self.push_rejected_delivery(
                op,
                name,
                LiveDelivery::rejected("too many pending native settings deliveries"),
            );
            return;
        }
        match self.native_delivery_admission(op, &name, &live) {
            Ok((id, revision)) => self.queue_delivered_settings(op, name, live, id, revision),
            Err(error) => {
                self.push_rejected_delivery(op, name, LiveDelivery::rejected(error));
            }
        }
    }

    pub(in crate::session) fn take_native_deliveries(&mut self, wait: bool) {
        loop {
            let mut index = 0;
            let mut blocked_on_admission = false;
            while index < self.deliveries.len() {
                match self.admit_delivery(index) {
                    Admission::Blocked => {
                        if wait {
                            blocked_on_admission = true;
                        }
                        // Keep later receipts moving: joining one releases
                        // its retained WorkAdmission charge.
                        index += 1;
                        continue;
                    }
                    Admission::Refused => continue,
                    Admission::Admitted => {}
                }
                if !wait
                    && !self.deliveries[index]
                        .worker
                        .as_ref()
                        .is_some_and(PreparedTask::is_finished)
                {
                    index += 1;
                    continue;
                }
                self.settle_delivery(index);
            }
            if !wait || !blocked_on_admission {
                return;
            }
            // Retry admissions only after later receipts have been consumed.
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }

    /// Whether `name`'s run moved since `live` was captured, so its bag no
    /// longer belongs to the running run.
    fn delivery_run_moved(&self, name: &str, live: &LiveSettings) -> bool {
        self.play
            .as_ref()
            .and_then(|play| play.script_native_run(name))
            != live.run
    }

    /// Record a settings receipt for `profile` under `op`.
    fn push_rejected_delivery(&mut self, op: OperationId, profile: String, delivery: LiveDelivery) {
        self.settings_writes.push(SettingsWrite {
            op,
            profile,
            result: SettingsResult::saved(delivery),
        });
    }

    /// The card and revision this delivery prepares at, or why not.
    fn native_delivery_admission(
        &self,
        op: OperationId,
        name: &str,
        live: &LiveSettings,
    ) -> Result<(script::CompiledId, u64), String> {
        let Some(play) = self.play.as_ref() else {
            return Err("no play".to_string());
        };
        let id = script::compiled_id(live.identity.strip_prefix("compiled:").unwrap_or(""))
            .ok_or_else(|| "native card unavailable".to_string())?;
        let revision =
            op.0.max(play.script_native_settings_revision(name).unwrap_or(1))
                .checked_add(1)
                .ok_or_else(|| "settings revision exhausted".to_string())?;
        Ok((id, revision))
    }

    /// Hand the admitted delivery to the worker queue, or record its refusal.
    fn queue_delivered_settings(
        &mut self,
        op: OperationId,
        name: String,
        live: LiveSettings,
        id: script::CompiledId,
        revision: u64,
    ) {
        let play = self.play.as_ref().expect("checked play");
        match play.script_prepare_config(id, revision, Arc::clone(&live.bag)) {
            Ok(worker) => self.deliveries.push(PendingDelivery {
                op,
                name,
                live,
                worker: Some(worker),
                admission: None,
            }),
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.deliveries.push(PendingDelivery {
                    op,
                    name,
                    live,
                    worker: None,
                    admission: Some((id, revision)),
                });
            }
            Err(error) => {
                self.push_rejected_delivery(op, name, LiveDelivery::rejected(error.to_string()))
            }
        }
    }

    /// Try the retained admission of the delivery at `index`.
    fn admit_delivery(&mut self, index: usize) -> Admission {
        let Some((id, revision)) = self.deliveries[index].admission else {
            return Admission::Admitted;
        };
        let result = self
            .play
            .as_ref()
            .ok_or_else(|| script::preparation::PreparationError::Unavailable("no play".into()))
            .and_then(|play| {
                play.script_prepare_config(
                    id,
                    revision,
                    Arc::clone(&self.deliveries[index].live.bag),
                )
            });
        match result {
            Ok(worker) => {
                self.deliveries[index].worker = Some(worker);
                self.deliveries[index].admission = None;
                Admission::Admitted
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => Admission::Blocked,
            Err(error) => {
                let pending = self.deliveries.remove(index);
                self.push_rejected_delivery(
                    pending.op,
                    pending.name,
                    LiveDelivery::rejected(error.to_string()),
                );
                Admission::Refused
            }
        }
    }

    /// Join the delivery at `index` and record how its bag landed.
    fn settle_delivery(&mut self, index: usize) {
        let mut pending = self.deliveries.remove(index);
        let worker = pending
            .worker
            .take()
            .expect("admitted delivery has a worker");
        let identity = worker.identity();
        let prepared = preparation_failure(worker.join());
        let delivery = if !self.delivery_is_current(&pending) {
            LiveDelivery::STALE
        } else if let Some(play) = &self.play {
            match prepared.and_then(|config| commit_prepared(config, identity)) {
                Ok(config) => {
                    pending.live.prepared = Some(config);
                    deliver_settings(play, &pending.name, Some(pending.live))
                }
                Err(error) => LiveDelivery::rejected(error),
            }
        } else {
            LiveDelivery::STALE
        };
        self.push_rejected_delivery(pending.op, pending.name, delivery);
    }

    /// Whether this receipt still belongs to `name`'s live run and edit.
    fn delivery_is_current(&self, pending: &PendingDelivery) -> bool {
        if !self.native_edit_current(&pending.name, &pending.live.identity, pending.op) {
            return false;
        }
        let Some(play) = self.play.as_ref() else {
            return false;
        };
        play.script_native_run(&pending.name) == pending.live.run
    }
}
