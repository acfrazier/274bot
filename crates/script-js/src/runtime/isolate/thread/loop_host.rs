use super::*;

impl LoopState {
    /// The host's requests against the script's paint, recovery anchor, probes and test seams.
    pub(super) fn host_cmd(&mut self, cmd: HostCmd) -> Flow {
        match cmd {
            HostCmd::PaintClick { id, generation } => self.on_paint_click(&id, generation),
            HostCmd::PaintSelect {
                key,
                name,
                generation,
            } => self.on_paint_select(&key, &name, generation),
            HostCmd::RecoveryAnchor { generation } => self.on_recovery_anchor(generation),
            HostCmd::Probe(expr, reply) => {
                let value: Result<serde_json::Value, String> =
                    crate::materialize::lineage_v8::eval(&mut self.runtime, &expr)
                        .map_err(|e| e.to_string());
                let _ = reply.send(value);
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            HostCmd::TestNoop => Flow::Continue,
            #[cfg(feature = "test-hooks")]
            HostCmd::TestCollectHeap(reply) => {
                let isolate = self.runtime.isolate();
                isolate.low_memory_notification();
                let used_heap_size = isolate.get_heap_statistics().used_heap_size();
                let _ = reply.send(used_heap_size);
                Flow::Continue
            }
            #[cfg(feature = "test-hooks")]
            HostCmd::TestBlock { release, entered } => {
                {
                    let (lock, cv) = &*entered;
                    *lock.lock().expect("test thread gate mutex is not poisoned") = true;
                    cv.notify_all();
                }
                let (lock, cv) = &*release;
                let mut open = lock.lock().expect("test thread gate mutex is not poisoned");
                while !*open {
                    open = cv
                        .wait(open)
                        .expect("test thread gate mutex is not poisoned");
                }
                Flow::Continue
            }
        }
    }

    fn on_paint_click(&mut self, id: &str, generation: u64) -> Flow {
        if self.paused
            || generation
                != self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            return Flow::Continue;
        }
        if !set_host_field(&mut self.runtime, "paintClick", HostValue::Str(id)) {
            let _ = self
                .out
                .send(ThreadMsg::Log("paintClick: no host handle".into()));
        }
        Flow::Continue
    }

    fn on_paint_select(&mut self, key: &str, name: &str, generation: u64) -> Flow {
        if self.paused
            || generation
                != self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            return Flow::Continue;
        }
        crate::materialize::paint_chrome::store_select(key, name);
        Flow::Continue
    }

    /// Samples the recovery anchor under the runaway bound and answers the host with it. Pause and a
    /// changed generation reject the sample; `host_hold` does not skip it, or SamplingAnchor would
    /// stick.
    fn on_recovery_anchor(&mut self, generation: u64) -> Flow {
        if self.paused
            || generation
                != self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            return self.finish_anchor(generation);
        }
        if !begin_interruptible_execution(
            &self.teardown,
            RECOVERY_ANCHOR_TICK,
            generation,
            Instant::now(),
        ) {
            return self.finish_anchor(generation);
        }
        let start = Instant::now();
        let observed_walk_outcome_seq = current_observed_walk_outcome_seq();
        let req = match call_interruptible(&mut self.runtime, &self.teardown, |runtime| {
            Ok::<_, JsError>(eval_recovery_anchor(runtime))
        })
        .unwrap_or(None)
        {
            Some((x, z, level)) => script::interact::InteractReq::RecoveryAnchor { x, z, level },
            None => script::interact::InteractReq::RecoveryAnchorNone,
        };
        // The heap limit ends the run: the sample is not answered.
        if self.heap_latch.exhausted() {
            stop_on_heap_exhaustion(
                &mut self.runtime,
                &self.out,
                self.last_tick,
                &self.teardown,
                &self.proof,
            );
            return Flow::Break;
        }
        let interrupt = finish_interruptible_execution(&mut self.runtime, &self.teardown);
        let pause_interrupted = interrupt.is_some_and(|interrupt| {
            interrupt.consumed && interrupt.owner == ExecutionInterrupt::Pause
        });
        report_interrupted_execution(
            &self.runtime,
            interrupt,
            &self.out,
            RECOVERY_ANCHOR_TICK,
            generation,
        );
        if start.elapsed() > EXECUTION_WATCHDOG_HORIZON && !pause_interrupted {
            let _ = self.out.send(ThreadMsg::Log(format!(
                "slow recoveryAnchor: {:?}",
                start.elapsed()
            )));
        }
        if !pause_interrupted
            && generation
                == self
                    .work_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            // Deliver the watchdog sample through the generation-fenced lifecycle path even
            // while gameplay is held; a seat batch here would be discarded.
            let _ = self.out.send(ThreadMsg::Work(WorkMsg::Interact {
                bytes: self.ipc.encode_interact_batch(&[req]),
                generation,
                observed_walk_outcome_seq,
            }));
        }
        self.finish_anchor(generation)
    }

    /// Reports that the recovery anchor sample is no longer in flight.
    fn finish_anchor(&self, generation: u64) -> Flow {
        let _ = self.out.send(ThreadMsg::Work(WorkMsg::InFlightDone {
            generation,
            tick: RECOVERY_ANCHOR_TICK,
        }));
        Flow::Continue
    }
}
