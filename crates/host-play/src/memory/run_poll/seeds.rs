use super::*;

/// One seed slot's state as read under its lock for this poll.
struct SeedSnapshot {
    status: scenario::RunnerStatus,
    on_start: bool,
    already_started: bool,
    duel: Option<DuelSlot>,
}

impl Run {
    /// Drive every seed slot once. Returns `(seeded, proved)` for this poll.
    pub(super) fn drive_seeds(
        &mut self,
        play: &Play,
        gatherer_fleet: bool,
    ) -> Result<(usize, usize), String> {
        let map = {
            let seeds = SEEDS.lock().expect("SEEDS mutex poisoned");
            seeds
                .as_ref()
                .cloned()
                .ok_or("memory seeds not installed")?
        };
        let mut seeded = 0usize;
        let mut proved = 0usize;
        for index in 0..self.names.len() {
            let (seed_step, proof_step) = self.drive_seed(play, index, &map, gatherer_fleet)?;
            seeded += seed_step;
            proved += proof_step;
        }
        Ok((seeded, proved))
    }

    /// Drive one seed slot. Returns its `(seeded, proved)` contribution.
    fn drive_seed(
        &mut self,
        play: &Play,
        index: usize,
        map: &HashMap<String, Arc<Mutex<Seed>>>,
        gatherer_fleet: bool,
    ) -> Result<(usize, usize), String> {
        let name = self.names[index].as_str();
        let seed_arc = map
            .get(name)
            .ok_or_else(|| format!("missing seed for {name}"))?
            .clone();
        let snapshot = snapshot_seed(play, name, &seed_arc);
        if let Some(failure) = snapshot.duel.as_ref().and_then(|duel| duel.gate.failure()) {
            return Err(self.duel_fleet_failure(play, failure)?);
        }
        let (seeded, proved) = match snapshot.status {
            scenario::RunnerStatus::Failed(msg) => {
                let failure = if gatherer_fleet {
                    format!("gatherer_missing_evidence:scenario_runner:{name}:{msg}")
                } else {
                    format!("benchmark seed/proof failed for {name}: {msg}")
                };
                if self.diagnostics {
                    self.write_diagnostics(play, Some(&failure))?;
                }
                return Err(failure);
            }
            scenario::RunnerStatus::Passed => (1, 1),
            _ if snapshot.on_start => {
                if !snapshot.already_started {
                    self.admit_seed_start(play, index, &seed_arc, snapshot.duel, gatherer_fleet)?;
                }
                (1, 0)
            }
            _ => (0, 0),
        };
        self.seed_native_failure(play, index, gatherer_fleet)?;
        Ok((seeded, proved))
    }

    /// Fail the run when a slot's script reports a native error.
    fn seed_native_failure(
        &mut self,
        play: &Play,
        index: usize,
        gatherer_fleet: bool,
    ) -> Result<(), String> {
        let name = self.names[index].as_str();
        if let Some(error) = play.script_last_error(name) {
            let failure = if gatherer_fleet {
                format!("gatherer_native_failure:{name}:{error}")
            } else {
                format!("{name}: {error}")
            };
            if self.diagnostics {
                self.write_diagnostics(play, Some(&failure))?;
            }
            return Err(failure);
        }
        Ok(())
    }

    /// Start a seed's script once its duel permit is granted.
    fn admit_seed_start(
        &mut self,
        play: &Play,
        index: usize,
        seed_arc: &Arc<Mutex<Seed>>,
        duel: Option<DuelSlot>,
        gatherer_fleet: bool,
    ) -> Result<(), String> {
        // A duel slot Starts only on a permit granted once every other slot
        // has reported clear since this request.
        let permitted = match duel.as_ref().map(|duel| duel.gate.poll_start(duel.slot)) {
            None | Some(StartPermit::Granted) => true,
            Some(StartPermit::Wait) => false,
            Some(StartPermit::Refused(failure)) => {
                return Err(self.duel_fleet_failure(play, failure)?);
            }
        };
        let name = self.names[index].as_str();
        if permitted && self.start_script(play, name)? {
            let mut seed = seed_arc.lock().expect("seed_arc mutex poisoned");
            seed.started = true;
            if gatherer_fleet {
                seed.runner.observe_script_running();
                crate::memory_diagnostics::gatherer_started(name);
            }
        }
        Ok(())
    }
}

/// Read one seed slot's runner status and start facts under its lock.
fn snapshot_seed(play: &Play, name: &str, seed_arc: &Arc<Mutex<Seed>>) -> SeedSnapshot {
    let mut seed = seed_arc.lock().expect("seed_arc mutex poisoned");
    if seed.runner.take_relog_login() {
        if let Some(arm) = play.arm(name) {
            arm.arm_explicit_login();
        }
    }
    let status = seed.runner.status();
    if let scenario::RunnerStatus::Running { step, .. } = &status {
        seed.last_step = Some(*step);
    }
    SeedSnapshot {
        status,
        on_start: seed.runner.on_start_script(),
        already_started: seed.started,
        duel: seed.duel.clone(),
    }
}
