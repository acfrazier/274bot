//! Thin Unix-socket IPC server wrapping [`host_play::lockstep_gym::LockstepGymEnv`] and an
//! isolated lockstep Lost City 289 child process for out-of-process RL trainers.

#[cfg(unix)]
#[path = "lockstep_gym_server_support/stage.rs"]
mod stage;

#[cfg(not(unix))]
fn main() {
    eprintln!("lockstep_gym_server requires a Unix host for Unix domain sockets");
    std::process::exit(1);
}

#[cfg(unix)]
mod unix_server {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    use host_play::lockstep_gym::{
        compute_escape_reward, ActionDispatchReport, EscapeOutcome, EscapeRewardConfig,
        EscapeStepMetrics, GymAction, LockstepGymEnv, ResetBatch, SlotObservation, StepBatch,
        OBS_BYTE_LEN,
    };
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::stage::{
        build_slot_configs, build_template, parse_config, ManagedEngine, ServerConfig,
    };

    const B64_TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const MIN_DITCH_ESCAPE_Z: i32 = 3490;

    struct SocketGuard(PathBuf);

    impl Drop for SocketGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[derive(Clone, Copy)]
    struct EpisodeTask {
        escape_z: Option<i32>,
        max_ticks: u32,
        prev_dist: i32,
        slot_died: [bool; 2],
    }

    #[derive(Clone, Copy, Deserialize)]
    #[serde(untagged)]
    enum RawIpcAction {
        V3([u8; 5]),
        LegacyV2([u8; 4]),
    }

    #[derive(Deserialize)]
    #[serde(tag = "cmd", rename_all = "snake_case")]
    enum IpcRequest {
        Reset {
            seed: u64,
            #[serde(default)]
            scenario: Option<Value>,
        },
        Step {
            actions: Vec<RawIpcAction>,
        },
        Shutdown,
    }

    pub fn entry() -> Result<(), String> {
        let cfg = parse_config()?;
        fs::create_dir_all(&cfg.work_dir).map_err(|e| format!("work_dir: {e}"))?;
        let mut engine = ManagedEngine::launch(&cfg)?;
        let template = build_template(&engine.stage_dir, &cfg)?;
        let slot_cfgs = build_slot_configs(cfg.slots);
        let mut env = LockstepGymEnv::connect_slots(&engine.engine_sock, &template, &slot_cfgs)
            .map_err(|e| format!("connect_slots: {e}"))?;

        let _ = fs::remove_file(&cfg.ipc_sock);
        let listener =
            UnixListener::bind(&cfg.ipc_sock).map_err(|e| format!("bind ipc_sock: {e}"))?;
        let _ipc_guard = SocketGuard(cfg.ipc_sock.clone());

        announce_ready(&cfg, engine.pid)?;
        let (stream, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
        let mut task = EpisodeTask {
            escape_z: None,
            max_ticks: 200,
            prev_dist: 0,
            slot_died: [false; 2],
        };
        handle_client(stream, &mut env, &mut task)?;
        drop(env);
        engine.terminate()
    }

    fn announce_ready(cfg: &ServerConfig, engine_pid: u32) -> Result<(), String> {
        let banner = json!({
            "ready": true,
            "ipc_sock": cfg.ipc_sock,
            "engine_pid": engine_pid,
            "server_pid": std::process::id(),
            "slots": cfg.slots,
            "ports": cfg.ports,
        });
        let mut out = std::io::stdout().lock();
        writeln!(out, "{banner}").map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())
    }

    fn handle_client(
        mut writer: UnixStream,
        env: &mut LockstepGymEnv,
        task: &mut EpisodeTask,
    ) -> Result<(), String> {
        let reader_sock = writer.try_clone().map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(reader_sock);
        let mut line = String::with_capacity(4096);
        loop {
            line.clear();
            let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (reply, should_quit) = dispatch_line(trimmed, env, task);
            write_json_line(&mut writer, &reply)?;
            if should_quit {
                return Ok(());
            }
        }
    }

    fn dispatch_line(raw: &str, env: &mut LockstepGymEnv, task: &mut EpisodeTask) -> (Value, bool) {
        let res = match serde_json::from_str::<IpcRequest>(raw) {
            Ok(IpcRequest::Reset { seed, scenario }) => {
                handle_reset(env, task, seed, scenario.as_ref())
            }
            Ok(IpcRequest::Step { actions }) => handle_step(env, task, &actions),
            Ok(IpcRequest::Shutdown) => return (json!({ "ok": true, "shutdown": true }), true),
            Err(err) => Err(err.to_string()),
        };
        match res {
            Ok(val) => (val, false),
            Err(err) => (json!({ "ok": false, "error": err }), false),
        }
    }

    fn handle_reset(
        env: &mut LockstepGymEnv,
        task: &mut EpisodeTask,
        seed: u64,
        scenario: Option<&Value>,
    ) -> Result<Value, String> {
        let (spec_val, escape_z, max_ticks) = unpack_scenario(scenario);
        let batch: ResetBatch = env
            .reset(seed, spec_val)
            .map_err(|e| format!("reset failed: {e}"))?;
        let obs = &batch.observations;
        let start_dist = match (escape_z, obs.first()) {
            (Some(ez), Some(s)) => s
                .tile
                .filter(|t| t.z >= MIN_DITCH_ESCAPE_Z)
                .map_or(0, |t| (t.z - (ez - 1)).max(0)),
            _ => 0,
        };
        let d0 = obs.first().is_some_and(|s| !s.logged_out && s.hp_eff <= 0);
        let d1 = obs.get(1).is_some_and(|s| !s.logged_out && s.hp_eff <= 0);
        *task = EpisodeTask {
            escape_z,
            max_ticks,
            prev_dist: start_dist,
            slot_died: [d0, d1],
        };
        Ok(encode_reset_reply(&batch, *task))
    }

    fn unpack_scenario(scenario: Option<&Value>) -> (Option<&Value>, Option<i32>, u32) {
        let Some(sc) = scenario else {
            return (None, None, 200);
        };
        let escape_z = sc
            .get("escape_z")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let max_ticks = sc
            .get("max_ticks")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(200)
            .max(1);
        let spec = sc.get("spec").or_else(|| sc.get("players").and(Some(sc)));
        (spec, escape_z, max_ticks)
    }

    fn handle_step(
        env: &mut LockstepGymEnv,
        task: &mut EpisodeTask,
        raw_actions: &[RawIpcAction],
    ) -> Result<Value, String> {
        let mut actions = Vec::with_capacity(raw_actions.len());
        for &raw in raw_actions {
            let act = match raw {
                RawIpcAction::V3([m, c, p, e, k]) => GymAction::new(m, c, p, e, k),
                RawIpcAction::LegacyV2([m, c, p, k]) => GymAction::from_legacy_v2(m, c, p, k),
            }
            .map_err(|e| e.to_string())?;
            actions.push(act);
        }
        let batch: StepBatch = env
            .step(&actions)
            .map_err(|e| format!("step failed: {e}"))?;
        Ok(encode_step_reply(&batch, task))
    }

    fn encode_obs_and_masks(observations: &[SlotObservation]) -> (Vec<String>, Vec<&[bool]>) {
        let obs = observations
            .iter()
            .map(|s| encode_base64_2196(s.obs.as_bytes()))
            .collect();
        let mask = observations
            .iter()
            .map(|s| s.action_mask.as_slice())
            .collect();
        (obs, mask)
    }

    fn encode_reset_reply(batch: &ResetBatch, task: EpisodeTask) -> Value {
        let (obs, mask) = encode_obs_and_masks(&batch.observations);
        let slots: Vec<Value> = batch
            .observations
            .iter()
            .map(|s| slot_info_json(s, None))
            .collect();
        json!({
            "ok": true,
            "obs": obs,
            "mask": mask,
            "info": {
                "engine_tick": batch.rpc.tick,
                "episode_tick": 0,
                "reset_ms": batch.rpc.reset_ms,
                "arena_npcs": batch.rpc.arena_npcs.len(),
                "escape_z": task.escape_z,
                "max_ticks": task.max_ticks,
                "dist_to_safe": task.prev_dist,
                "slots": slots,
            }
        })
    }

    fn encode_step_reply(batch: &StepBatch, task: &mut EpisodeTask) -> Value {
        let (obs, mask) = encode_obs_and_masks(&batch.observations);
        let slots: Vec<Value> = batch
            .observations
            .iter()
            .zip(batch.dispatch_reports.iter())
            .map(|(s, rep)| slot_info_json(s, Some(rep)))
            .collect();
        let eval = evaluate_task_outcomes(batch, task);
        json!({
            "ok": true,
            "obs": obs,
            "mask": mask,
            "rewards": eval.rewards,
            "terminated": eval.terminated,
            "truncated": eval.truncated,
            "info": {
                "engine_tick": batch.engine_tick,
                "episode_tick": batch.episode_tick,
                "outcome": eval.outcome_label,
                "escaped_via": eval.escaped_via,
                "dist_to_safe": task.prev_dist,
                "slots": slots,
            }
        })
    }

    struct StepTaskEval {
        rewards: Vec<f32>,
        terminated: Vec<bool>,
        truncated: Vec<bool>,
        outcome_label: &'static str,
        escaped_via: Option<&'static str>,
    }

    fn evaluate_task_outcomes(batch: &StepBatch, task: &mut EpisodeTask) -> StepTaskEval {
        for (idx, obs) in batch.observations.iter().enumerate().take(2) {
            if !obs.logged_out && (obs.hp_eff <= 0 || batch.terminated[idx]) {
                task.slot_died[idx] = true;
            }
        }
        if let Some(escape_z) = task.escape_z {
            return evaluate_escape_slot0(batch, task, escape_z);
        }
        evaluate_non_escape(batch, task)
    }

    fn evaluate_non_escape(batch: &StepBatch, task: &EpisodeTask) -> StepTaskEval {
        let n = batch.observations.len();
        let any_dead = task.slot_died.iter().take(n).any(|&d| d);
        let terminated: Vec<bool> = (0..n)
            .map(|i| batch.terminated[i] || task.slot_died[i])
            .collect();
        let any_term = any_dead || batch.any_terminated();
        let hit_cap = batch.episode_tick >= task.max_ticks && !any_term;
        let rewards = if task.slot_died[0] && batch.rewards[0] > -1.0 {
            if n == 2 {
                vec![-1.0, 1.0]
            } else {
                vec![-1.0]
            }
        } else {
            batch.rewards.clone()
        };
        let outcome_label = match (any_dead, any_term, hit_cap) {
            (true, _, _) => "died",
            (_, true, _) => "terminated",
            (_, _, true) => "truncated",
            _ => "ongoing",
        };
        StepTaskEval {
            rewards,
            terminated,
            truncated: vec![hit_cap; n],
            outcome_label,
            escaped_via: None,
        }
    }

    fn evaluate_escape_slot0(
        batch: &StepBatch,
        task: &mut EpisodeTask,
        escape_z: i32,
    ) -> StepTaskEval {
        let obs0 = &batch.observations[0];
        let died = task.slot_died[0];
        let crossed = !died
            && obs0
                .tile
                .is_some_and(|t| t.z >= MIN_DITCH_ESCAPE_Z && t.z < escape_z);
        let escaped = !died && (obs0.logged_out || crossed);
        let is_trunc = !died && !escaped && batch.episode_tick >= task.max_ticks;
        let dist = if escaped {
            0
        } else {
            obs0.tile
                .filter(|t| !died && t.z >= MIN_DITCH_ESCAPE_Z)
                .map_or(task.prev_dist, |t| (t.z - (escape_z - 1)).max(0))
        };
        let (outcome, label) = match (died, escaped, is_trunc) {
            (true, _, _) => (EscapeOutcome::Died, "died"),
            (_, true, _) => (EscapeOutcome::Escaped, "escaped"),
            (_, _, true) => (EscapeOutcome::Truncated, "truncated"),
            _ => (EscapeOutcome::Ongoing, "ongoing"),
        };
        let max_hp = ((obs0.obs.f32_slice()[1] * 99.0).round() as i32).max(1);
        let r0 = compute_escape_reward(
            &EscapeRewardConfig::default(),
            EscapeStepMetrics {
                prev_dist: task.prev_dist,
                dist,
                hp: if died { 0 } else { obs0.hp_eff },
                max_hp,
            },
            outcome,
        );
        task.prev_dist = dist;
        let n = batch.observations.len();
        let rewards = if n == 2 { vec![r0, -r0] } else { vec![r0] };
        let via = match (escaped && obs0.logged_out, crossed) {
            (true, _) => Some("logout"),
            (_, true) => Some("ditch"),
            _ => None,
        };
        StepTaskEval {
            rewards,
            terminated: vec![died || escaped; n],
            truncated: vec![is_trunc; n],
            outcome_label: label,
            escaped_via: via,
        }
    }

    fn slot_info_json(slot: &SlotObservation, rep: Option<&ActionDispatchReport>) -> Value {
        let f = slot.obs.f32_slice();
        json!({
            "server_slot": slot.server_slot,
            "hp_eff": slot.hp_eff,
            "max_hp": ((f[1] * 99.0).round() as i32).max(1),
            "prayer_eff": (f[2] * 99.0).round() as i32,
            "sa_energy": (f[12] * 1000.0).round() as i32,
            "sa_armed": f[13] > 0.5,
            "prot_melee": f[20] > 0.5,
            "attack_rem": (f[26] * 8.0).round() as i32,
            "eat_rem": (f[27] * 3.0).round() as i32,
            "logout_lock_rem": (f[30] * 16.0).round() as i32,
            "tile": slot.tile.map(|t| [t.x, t.z, t.level]),
            "wilderness_level": slot.wilderness_level,
            "logged_out": slot.logged_out,
            "user_events_emitted": rep.map_or(0, |r| r.user_events_emitted),
            "pray_sent": rep.is_some_and(|r| r.pray_sent),
            "consume_sent": rep.map_or(0, |r| r.consume_sent),
            "switch_sent": rep.map_or(0, |r| r.switch_sent),
            "terminal_op_sent": rep.is_some_and(|r| r.terminal_op_sent),
        })
    }

    fn encode_base64_2196(bytes: &[u8; OBS_BYTE_LEN]) -> String {
        let mut out = Vec::with_capacity((OBS_BYTE_LEN / 3) * 4);
        for &[c0, c1, c2] in bytes.as_chunks::<3>().0 {
            let triple = (u32::from(c0) << 16) | (u32::from(c1) << 8) | u32::from(c2);
            out.push(B64_TABLE[((triple >> 18) & 0x3f) as usize]);
            out.push(B64_TABLE[((triple >> 12) & 0x3f) as usize]);
            out.push(B64_TABLE[((triple >> 6) & 0x3f) as usize]);
            out.push(B64_TABLE[(triple & 0x3f) as usize]);
        }
        String::from_utf8(out).expect("base64 table contains only valid ASCII bytes")
    }

    fn write_json_line(writer: &mut UnixStream, payload: &Value) -> Result<(), String> {
        let mut buf = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        buf.push(b'\n');
        writer.write_all(&buf).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())
    }
}

#[cfg(unix)]
fn main() {
    if let Err(err) = unix_server::entry() {
        eprintln!("lockstep_gym_server error: {err}");
        std::process::exit(1);
    }
}
